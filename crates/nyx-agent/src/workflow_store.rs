//! Workflows on disk. The shipped ones come from
//! `nyx_core::workflow::BUILTIN`; the user's live in `{config}/workflows/`
//! as `<id>.toml`, and one with a shipped id replaces it, like playbooks.
//! Every one passes the shape check and the hard-class lock: a hard-class
//! command must be marked risky, and a risky one runs behind its rail (backed
//! up first, or refused) every time, whatever a shared file says.

use std::path::{Path, PathBuf};

use nyx_core::pulse_writer::write_atomic;
use nyx_core::workflow::share::{self, GateCommand};
use nyx_core::workflow::{self as wf, Template};

use crate::workflow_gate::lock_check;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Shipped,
    /// The user's copy of a shipped workflow (Reset puts the shipped one back).
    Edited,
    Yours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub template: Template,
    pub source: Source,
}

/// What an import would bring in, shown before the person says yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub template: Template,
    pub commands: Vec<GateCommand>,
}

/// `{config}/workflows`
pub fn dir(config_dir: &Path) -> PathBuf {
    config_dir.join("workflows")
}

fn file_for(config_dir: &Path, id: &str) -> PathBuf {
    dir(config_dir).join(format!("{id}.toml"))
}

/// Parse, check the shape and the hard-class lock.
pub fn parse(text: &str) -> Result<Template, String> {
    let t = wf::parse(text)?;
    lock_check(&t)?;
    Ok(t)
}

/// The shipped workflows with the user's on top, by id, and the user files
/// that were refused, each naming the file and why.
pub fn load(config_dir: &Path) -> (Vec<Loaded>, Vec<String>) {
    let mut out: Vec<Loaded> = wf::builtins()
        .into_iter()
        .filter(|t| lock_check(t).is_ok())
        .map(|t| Loaded {
            template: t,
            source: Source::Shipped,
        })
        .collect();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir(config_dir))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "toml"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut problems = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let t = match parse(&text) {
            Ok(t) => t,
            Err(e) => {
                problems.push(format!("{name}: {e}"));
                continue;
            }
        };
        if name != format!("{}.toml", t.id) {
            problems.push(format!(
                "{name}: its id is `{}`; name the file {}.toml",
                t.id, t.id
            ));
            continue;
        }
        match out.iter_mut().find(|l| l.template.id == t.id) {
            Some(l) => {
                *l = Loaded {
                    template: t,
                    source: Source::Edited,
                }
            }
            None => out.push(Loaded {
                template: t,
                source: Source::Yours,
            }),
        }
    }
    (out, problems)
}

/// The workflow called `id`, the user's copy first.
pub fn find(config_dir: &Path, id: &str) -> Option<Template> {
    load(config_dir)
        .0
        .into_iter()
        .find(|l| l.template.id == id)
        .map(|l| l.template)
}

/// Save the editor's template as `{config}/workflows/<id>.toml`: its vars
/// filled from its gates, then the shape check and the hard-class lock.
pub fn save(config_dir: &Path, t: Template) -> Result<Template, String> {
    let t = share::finish(t)?;
    lock_check(&t)?;
    write_atomic(&file_for(config_dir, &t.id), &share::export(&t)?)?;
    Ok(t)
}

/// Save a new workflow. Unlike [`save`], it never replaces one the user
/// already has, shipped or their own.
pub fn create(config_dir: &Path, t: Template) -> Result<Template, String> {
    if find(config_dir, &t.id).is_some() {
        return Err(format!(
            "You already have a workflow with the id `{}`. Give this one another name.",
            t.id
        ));
    }
    save(config_dir, t)
}

/// Remove the user's file: an edited shipped workflow goes back to the
/// shipped one, and one of the user's own is gone.
pub fn reset(config_dir: &Path, id: &str) -> Result<(), String> {
    if !nyx_core::playbook::id_ok(id) || id.len() > wf::ID_MAX {
        return Err(format!("`{id}` is not a valid workflow id"));
    }
    let path = file_for(config_dir, id);
    if !path.exists() {
        return Err(format!("`{id}` has no copy of yours to reset"));
    }
    std::fs::remove_file(path).map_err(|e| e.to_string())
}

/// The file a share sends: the workflow as one TOML file.
pub fn export(config_dir: &Path, id: &str) -> Result<String, String> {
    let t = find(config_dir, id).ok_or_else(|| format!("There is no workflow called {id}."))?;
    share::export(&t)
}

/// Read a shared file without saving it: the template and every command a
/// gate would run. A hard-class command not marked risky is refused here.
pub fn preview(text: &str) -> Result<Preview, String> {
    let template = parse(text)?;
    let commands = share::commands(&template);
    Ok(Preview { template, commands })
}

/// Save a shared file as one of yours. Its commands run on their rails like
/// any other gate. It never replaces a workflow you already have.
pub fn import(config_dir: &Path, text: &str) -> Result<Template, String> {
    let p = preview(text)?;
    if find(config_dir, &p.template.id).is_some() {
        return Err(format!(
            "You already have a workflow called `{}`. Import it as a copy, or reset yours first.",
            p.template.id
        ));
    }
    save(config_dir, p.template)
}

/// Save a shared file as a copy beside the workflow it clashes with: the
/// first free id of `<id>-copy`, `<id>-copy-2`, … and the name marked
/// "(copy)". The workflow already there is untouched.
pub fn import_copy(config_dir: &Path, text: &str) -> Result<Template, String> {
    const MARK: &str = " (copy)";
    let mut t = preview(text)?.template;
    t.id = copy_id(config_dir, &t.id);
    let keep = wf::NAME_MAX - MARK.chars().count();
    t.name = format!("{}{MARK}", t.name.chars().take(keep).collect::<String>());
    create(config_dir, t)
}

/// The first of `<id>-copy`, `<id>-copy-2`, … that no workflow has, with
/// `id` cut so each fits [`wf::ID_MAX`].
fn copy_id(config_dir: &Path, id: &str) -> String {
    let taken: Vec<String> = load(config_dir)
        .0
        .into_iter()
        .map(|l| l.template.id)
        .collect();
    (1..)
        .map(|n| {
            let tail = if n == 1 {
                "-copy".to_string()
            } else {
                format!("-copy-{n}")
            };
            let base = id[..id.len().min(wf::ID_MAX - tail.len())].trim_end_matches('-');
            format!("{base}{tail}")
        })
        .find(|c| !taken.contains(c))
        .expect("an unbounded range always has a free id")
}

#[cfg(test)]
mod tests {
    use nyx_core::workflow::{Gate, Retry, TemplateStep};

    use super::*;
    use crate::harness::test_dir;

    fn cleanup(run: &str, risky: bool) -> Template {
        Template {
            id: "tidy-downloads".into(),
            name: "Tidy downloads".into(),
            summary: "Clear out old downloads and check the space came back.".into(),
            retry: Retry::default(),
            vars: vec![],
            steps: vec![
                TemplateStep {
                    name: "Clean up".into(),
                    done_when: "The old folder is gone.".into(),
                    gate: Gate::Command {
                        run: run.into(),
                        expect: String::new(),
                        risky,
                        stays_up_s: 0,
                    },
                },
                TemplateStep {
                    name: "Done".into(),
                    done_when: "You checked the space.".into(),
                    gate: Gate::Human {
                        ask: "Is the space back?".into(),
                    },
                },
            ],
        }
    }

    fn text(t: &Template) -> String {
        share::export(t).unwrap()
    }

    #[test]
    fn an_exported_template_imports_to_the_same_template() {
        let from = test_dir("wf-store-from");
        let to = test_dir("wf-store-to");
        let saved = save(&from, cleanup("rm -rf ~/Downloads/old", true)).unwrap();
        let file = export(&from, "tidy-downloads").unwrap();
        let back = import(&to, &file).unwrap();
        assert_eq!(back, saved);
        assert_eq!(find(&to, "tidy-downloads"), Some(saved));
    }

    #[test]
    fn a_hard_class_command_not_marked_risky_is_refused_on_import() {
        let to = test_dir("wf-store-hard");
        let file = text(&cleanup("rm -rf ~/Downloads/old", false));
        let refused = "step \"Clean up\" is a hard-class action (Delete) and must be marked risky; it runs behind its rail or not at all";
        assert_eq!(preview(&file).unwrap_err(), refused);
        assert_eq!(import(&to, &file).unwrap_err(), refused);
        assert!(!dir(&to).join("tidy-downloads.toml").exists());
    }

    #[test]
    fn an_import_that_runs_commands_lists_them_and_saves_with_no_yes() {
        let to = test_dir("wf-store-yes");
        let file = text(&cleanup("rm -rf ~/Downloads/old", true));
        let p = preview(&file).unwrap();
        assert_eq!(
            p.commands,
            [GateCommand {
                step: "Clean up".into(),
                run: "rm -rf ~/Downloads/old".into(),
                risky: true
            }]
        );
        let saved = import(&to, &file).unwrap();
        assert_eq!(saved.id, "tidy-downloads");
        assert_eq!(
            find(&to, "tidy-downloads"),
            Some(cleanup("rm -rf ~/Downloads/old", true))
        );
    }

    #[test]
    fn an_import_never_replaces_a_workflow_you_have() {
        let to = test_dir("wf-store-dupe");
        let mut t = cleanup("rm -rf ~/Downloads/old", true);
        t.id = "default".into();
        assert_eq!(
            import(&to, &text(&t)).unwrap_err(),
            "You already have a workflow called `default`. Import it as a copy, or reset yours first."
        );
    }

    #[test]
    fn an_import_as_a_copy_saves_beside_the_one_you_have() {
        let cfg = test_dir("wf-store-copy");
        let mine = save(&cfg, cleanup("rm -rf ~/Downloads/old", true)).unwrap();
        let file = dir(&cfg).join("tidy-downloads.toml");
        let before = std::fs::read_to_string(&file).unwrap();
        let shared = text(&cleanup("rm -rf ~/Downloads/older", true));

        let copy = import_copy(&cfg, &shared).unwrap();
        assert_eq!(copy.id, "tidy-downloads-copy");
        assert_eq!(copy.name, "Tidy downloads (copy)");
        assert_eq!(
            find(&cfg, "tidy-downloads-copy").unwrap().steps[0].gate,
            Gate::Command {
                run: "rm -rf ~/Downloads/older".into(),
                expect: String::new(),
                risky: true,
                stays_up_s: 0,
            }
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert_eq!(find(&cfg, "tidy-downloads"), Some(mine));

        assert_eq!(
            import_copy(&cfg, &shared).unwrap().id,
            "tidy-downloads-copy-2"
        );
    }

    #[test]
    fn a_copy_id_is_cut_to_fit() {
        let cfg = test_dir("wf-store-copy-long");
        let mut t = cleanup("rm -rf ~/Downloads/old", true);
        t.id = "a".repeat(wf::ID_MAX);
        t.name = "N".repeat(wf::NAME_MAX);
        save(&cfg, t.clone()).unwrap();
        let copy = import_copy(&cfg, &text(&t)).unwrap();
        assert_eq!(copy.id, format!("{}-copy", "a".repeat(wf::ID_MAX - 5)));
        assert_eq!(
            copy.name,
            format!("{} (copy)", "N".repeat(wf::NAME_MAX - 7))
        );
        let again = import_copy(&cfg, &text(&t)).unwrap();
        assert_eq!(again.id, format!("{}-copy-2", "a".repeat(wf::ID_MAX - 7)));
    }

    #[test]
    fn your_copy_of_a_shipped_workflow_replaces_it_until_reset() {
        let cfg = test_dir("wf-store-edit");
        let mut t = find(&cfg, "app-update").unwrap();
        t.retry = Retry {
            max: 5,
            backoff_s: 10,
        };
        save(&cfg, t).unwrap();
        let (all, problems) = load(&cfg);
        assert!(problems.is_empty());
        let edited = all.iter().find(|l| l.template.id == "app-update").unwrap();
        assert_eq!(edited.source, Source::Edited);
        assert_eq!(edited.template.retry.max, 5);
        reset(&cfg, "app-update").unwrap();
        assert_eq!(find(&cfg, "app-update").unwrap().retry.max, 2);
    }

    #[test]
    fn a_new_workflow_never_replaces_one_you_have() {
        let cfg = test_dir("wf-store-create");
        let mine = save(&cfg, cleanup("rm -rf ~/Downloads/old", true)).unwrap();
        let file = dir(&cfg).join("tidy-downloads.toml");
        let before = std::fs::read_to_string(&file).unwrap();

        let mut other = cleanup("rm -rf ~/Downloads/older", true);
        other.name = "Tidy downloads again".into();
        assert_eq!(
            create(&cfg, other).unwrap_err(),
            "You already have a workflow with the id `tidy-downloads`. Give this one another name."
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert_eq!(find(&cfg, "tidy-downloads"), Some(mine));

        let mut shipped = cleanup("rm -rf ~/Downloads/old", true);
        shipped.id = "app-update".into();
        assert!(create(&cfg, shipped).is_err());
        assert!(!dir(&cfg).join("app-update.toml").exists());

        let mut fresh = cleanup("rm -rf ~/Downloads/old", true);
        fresh.id = "tidy-downloads-2".into();
        assert_eq!(create(&cfg, fresh).unwrap().id, "tidy-downloads-2");
    }

    #[test]
    fn reset_rejects_path_traversal_ids() {
        let cfg = test_dir("wf-store-traversal");
        let outside = cfg.join("outside.toml");
        std::fs::write(&outside, "keep = true\n").unwrap();
        assert!(reset(&cfg, "../outside").is_err());
        assert!(reset(&cfg, "/tmp/anything").is_err());
        assert!(outside.exists(), "outside .toml file must not be deleted");
    }
}
