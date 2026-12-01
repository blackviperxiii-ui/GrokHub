//! Sharing a workflow: one TOML file out, the same file back in. The file is
//! the template as it is saved, so an export imports to the same template.
//! Before an import, [`commands`] lists every command a gate would run, for
//! the person to read and say yes to.

use super::{check, placeholders, Gate, Template};

/// A command a gate would run, as the import preview shows it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GateCommand {
    pub step: String,
    pub run: String,
    pub risky: bool,
}

/// The `{name}`s the gates use, in order of first use.
pub fn used_vars(t: &Template) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in &t.steps {
        let mut g = s.gate.clone();
        for text in g.texts_mut() {
            for n in placeholders(text) {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    out
}

/// An editor's template made whole: its vars are the ones its gates use,
/// then the shape check.
pub fn finish(mut t: Template) -> Result<Template, String> {
    t.vars = used_vars(&t);
    check(&t)?;
    Ok(t)
}

/// The template as one TOML file, with a header saying what it is.
pub fn export(t: &Template) -> Result<String, String> {
    let body = toml::to_string(t).map_err(|e| e.to_string())?;
    Ok(format!(
        "# {} workflow: {}\n# Import it in Settings > Playbooks. Every command it runs is shown before you say yes.\n\n{body}",
        crate::brand::product_name(),
        t.name
    ))
}

/// Every command a gate would run, in step order.
pub fn commands(t: &Template) -> Vec<GateCommand> {
    t.steps
        .iter()
        .filter_map(|s| match &s.gate {
            Gate::Command { run, risky, .. } => Some(GateCommand {
                step: s.name.clone(),
                run: run.clone(),
                risky: *risky,
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{builtins, parse, Retry, TemplateStep};
    use super::*;

    fn step(name: &str, gate: Gate) -> TemplateStep {
        TemplateStep {
            name: name.into(),
            done_when: format!("{name} is done."),
            gate,
        }
    }

    fn mine() -> Template {
        Template {
            id: "shader-check".into(),
            name: "Shader check".into(),
            summary: "Clear the cache and check the frame rate.".into(),
            retry: Retry {
                max: 4,
                backoff_s: 10,
            },
            vars: vec![],
            steps: vec![
                step(
                    "Clear",
                    Gate::Command {
                        run: "{clear}".into(),
                        expect: String::new(),
                        risky: true,
                        stays_up_s: 0,
                    },
                ),
                step(
                    "Measure",
                    Gate::Command {
                        run: "{fps} --seconds 30".into(),
                        expect: r"fps \d{2,}".into(),
                        risky: false,
                        stays_up_s: 0,
                    },
                ),
                step(
                    "Looks right",
                    Gate::Human {
                        ask: "Does {game} look right?".into(),
                    },
                ),
            ],
        }
    }

    #[test]
    fn finish_fills_vars_in_order_of_first_use() {
        let t = finish(mine()).unwrap();
        assert_eq!(t.vars, ["clear", "fps", "game"]);
    }

    #[test]
    fn an_export_imports_to_the_same_template() {
        let t = finish(mine()).unwrap();
        let text = export(&t).unwrap();
        assert!(text.starts_with("# "));
        assert_eq!(parse(&text).unwrap(), t);
    }

    #[test]
    fn every_shipped_workflow_round_trips() {
        for t in builtins() {
            assert_eq!(parse(&export(&t).unwrap()).unwrap(), t, "{}", t.id);
        }
    }

    #[test]
    fn commands_lists_each_command_gate_in_step_order() {
        let t = finish(mine()).unwrap();
        assert_eq!(
            commands(&t),
            [
                GateCommand {
                    step: "Clear".into(),
                    run: "{clear}".into(),
                    risky: true
                },
                GateCommand {
                    step: "Measure".into(),
                    run: "{fps} --seconds 30".into(),
                    risky: false
                },
            ]
        );
    }

    #[test]
    fn finish_runs_the_shape_check() {
        let mut t = mine();
        t.retry.max = 11;
        assert_eq!(finish(t).unwrap_err(), "retry.max must be 1 to 10");
    }
}
