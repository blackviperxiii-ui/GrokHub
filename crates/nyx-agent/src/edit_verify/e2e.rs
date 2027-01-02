//! A short browser check when an edit touches the UI: finds the project's
//! Playwright or Cypress setup and runs its smoke specs, not the whole suite.

use std::path::Path;

use super::{scope, shell_single_arg, VerifyCommand};

/// Files that draw the UI but hold no code to lint or unit test.
const UI_ASSETS: &[&str] = &["css", "scss", "sass", "less", "html", "vue", "svelte"];

/// Most specs one smoke run takes.
const SPECS_MAX: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Runner {
    Playwright,
    Cypress,
}

/// A stylesheet, page or component file.
pub(crate) fn is_ui_asset(path: &str) -> bool {
    UI_ASSETS.contains(&scope::ext(path).as_str())
}

fn is_ui_path(path: &str) -> bool {
    is_ui_asset(path) || matches!(scope::ext(path).as_str(), "tsx" | "jsx")
}

fn has_config(workspace: &Path, name: &str) -> bool {
    ["ts", "js", "mts", "mjs", "cts", "cjs"]
        .iter()
        .any(|ext| workspace.join(format!("{name}.config.{ext}")).is_file())
}

fn installed(workspace: &Path, bin: &str) -> bool {
    let bins = workspace.join("node_modules").join(".bin");
    bins.join(bin).is_file() || bins.join(format!("{bin}.cmd")).is_file()
}

/// The browser runner this project has set up and installed. One it only
/// lists in package.json would have to be downloaded first.
pub(super) fn runner(workspace: &Path) -> Option<Runner> {
    if has_config(workspace, "playwright") && installed(workspace, "playwright") {
        Some(Runner::Playwright)
    } else if has_config(workspace, "cypress") && installed(workspace, "cypress") {
        Some(Runner::Cypress)
    } else {
        None
    }
}

/// True for a spec file of either runner.
pub(super) fn is_spec(path: &str, text: &str) -> bool {
    path.contains(".cy.") || text.contains("@playwright/test")
}

/// The smoke check for a turn that changed `paths`, or `None` when no UI
/// file changed or no runner is ready.
pub(super) fn smoke(workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
    let runner = runner(workspace)?;
    let changed = scope::relative_all(workspace, paths).unwrap_or_default();
    let specs = specs(workspace, runner)?;
    let spec_changed = |p: &String| specs.iter().any(|(spec, _)| spec == p);
    if !paths.iter().any(|p| is_ui_path(p)) && !changed.iter().any(spec_changed) {
        return None;
    }
    let pick = |want: &dyn Fn(&str, &str) -> bool| -> Vec<&str> {
        specs
            .iter()
            .filter(|(path, text)| want(path, text))
            .map(|(path, _)| path.as_str())
            .take(SPECS_MAX)
            .collect()
    };
    // The specs just edited, else the ones the project calls smoke, else one
    // spec: enough to see that the page still loads.
    let mut tagged = false;
    let mut chosen = pick(&|path, _| changed.iter().any(|c| c == path));
    if chosen.is_empty() {
        chosen = pick(&|path, _| path.to_ascii_lowercase().contains("smoke"));
    }
    if chosen.is_empty() && runner == Runner::Playwright {
        chosen = pick(&|_, text| text.contains("@smoke"));
        tagged = !chosen.is_empty();
    }
    if chosen.is_empty() {
        chosen = pick(&|_, _| true);
        chosen.truncate(1);
    }
    if chosen.is_empty() {
        return None;
    }
    let command = match runner {
        Runner::Playwright => {
            // `list` never stops to serve a report. Pictures are left to the
            // full suite: an intended restyle always differs from the old one.
            let mut c = String::from(
                "npx --no-install playwright test --reporter=list --max-failures=1 --ignore-snapshots",
            );
            if tagged {
                c.push_str(" --grep ");
                c.push_str(&shell_single_arg("@smoke"));
            }
            for spec in &chosen {
                c.push(' ');
                // Playwright reads a file argument as a regular expression.
                c.push_str(&shell_single_arg(&regex::escape(spec).replace("\\-", "-")));
            }
            c
        }
        Runner::Cypress => format!(
            "npx --no-install cypress run --spec {}",
            shell_single_arg(&chosen.join(","))
        ),
    };
    let name = match runner {
        Runner::Playwright => "Playwright",
        Runner::Cypress => "Cypress",
    };
    Some(VerifyCommand {
        kind: "e2e",
        command,
        label: format!("{name} smoke: {}", chosen.join(", ")),
    })
}

/// The smoke checks for `paths` from the workspace root, each from the
/// nearest folder with a browser runner.
pub(super) fn smokes(workspace: &Path, paths: &[String]) -> Vec<(String, VerifyCommand)> {
    let mut by: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for path in paths {
        if let Some(dir) = super::owner::browser_dir(workspace, path) {
            let inner = if dir.is_empty() {
                path.as_str()
            } else {
                &path[dir.len() + 1..]
            };
            by.entry(dir).or_default().push(inner.to_string());
        }
    }
    by.into_iter()
        .filter_map(|(dir, inner)| {
            let cmd = smoke(&workspace.join(&dir), &inner)?;
            Some((dir, cmd))
        })
        .collect()
}

fn specs(workspace: &Path, runner: Runner) -> Option<Vec<(String, String)>> {
    let files = scope::files(workspace)?;
    Some(
        files
            .into_iter()
            .filter(|p| match runner {
                Runner::Playwright => p.contains(".spec.") || p.contains(".test."),
                Runner::Cypress => p.contains(".cy."),
            })
            .filter_map(|p| {
                let text = std::fs::read_to_string(workspace.join(&p)).ok()?;
                // Vitest and Jest use the same file names.
                let ours = runner == Runner::Cypress || text.contains("@playwright/test");
                ours.then_some((p, text))
            })
            .collect(),
    )
}

/// Why the browser never got to run a spec, from a failed run's output. That
/// says something about this computer, not about the edit. Only a line that
/// opens with the message counts: a failed assertion can quote the same words.
pub(crate) fn could_not_start(output: &str) -> Option<&'static str> {
    let mut why = None;
    let mut some_passed = false;
    for line in output.lines() {
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || c == '║');
        let error = line.strip_prefix("Error: ");
        let text = error.unwrap_or(line);
        let found = if text.starts_with("browserType.launch")
            && text.contains("Executable doesn't exist")
        {
            Some("Playwright's browser is not installed")
        } else if text.starts_with("Host system is missing dependencies") {
            Some("Playwright's browser is missing system libraries")
        } else if text.starts_with("Cypress binary is missing")
            || text.starts_with("No version of Cypress is installed")
            || (text.starts_with("The cypress npm package") && text.contains("binary is missing"))
        {
            Some("Cypress's browser is not installed")
        } else if text.starts_with("Cypress failed to start") {
            Some("Cypress can't start on this computer")
        } else if text.starts_with("Cypress failed to verify that your server is running")
            // A server the config itself starts fails with its own message.
            || (text.starts_with("page.goto: ")
                && (text.contains("CONNECTION_REFUSED") || text.contains("Could not connect")))
        {
            Some("the app's server is not running")
        } else {
            None
        };
        // Another error is a spec that ran and failed.
        if found.is_none() && error.is_some() && !text.starts_with("browserType.launch") {
            return None;
        }
        some_passed |= line
            .split_once(" passed")
            .is_some_and(|(n, _)| n.parse::<u32>().is_ok());
        why = why.or(found);
    }
    // A spec that passed had its browser and its server.
    why.filter(|_| !some_passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, path: &str, text: &str) {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    const SPEC: &str = "import { test } from '@playwright/test';\n";

    fn command(dir: &Path, path: &str) -> Option<String> {
        smoke(dir, &[path.to_string()]).map(|c| c.command)
    }

    #[test]
    fn a_ui_edit_runs_the_projects_playwright_smoke() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        write(dir, "playwright.config.ts", "");
        write(dir, "src/App.tsx", "");
        write(dir, "src/app.test.ts", "import { it } from 'vitest';\n");
        write(dir, "e2e/about.spec.ts", SPEC);
        write(dir, "e2e/home.spec.ts", SPEC);
        // Listed but not installed: nothing to run.
        assert_eq!(command(dir, "src/App.tsx"), None);

        write(dir, "node_modules/.bin/playwright", "");
        let base =
            "npx --no-install playwright test --reporter=list --max-failures=1 --ignore-snapshots";
        assert_eq!(
            command(dir, "src/App.tsx"),
            Some(format!(
                "{base} {}",
                shell_single_arg("e2e/about\\.spec\\.ts")
            ))
        );
        assert_eq!(
            command(dir, "e2e/home.spec.ts"),
            Some(format!(
                "{base} {}",
                shell_single_arg("e2e/home\\.spec\\.ts")
            ))
        );
        write(
            dir,
            "e2e/home.spec.ts",
            &format!("{SPEC}test('opens @smoke', () => {{}});\n"),
        );
        assert_eq!(
            command(dir, "src/style.css"),
            Some(format!(
                "{base} --grep {} {}",
                shell_single_arg("@smoke"),
                shell_single_arg("e2e/home\\.spec\\.ts")
            ))
        );
        assert_eq!(command(dir, "src/server.ts"), None);
    }

    #[test]
    fn a_ui_edit_runs_the_projects_cypress_smoke() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        write(dir, "cypress.config.js", "");
        write(dir, "node_modules/.bin/cypress", "");
        write(dir, "cypress/e2e/cart.cy.js", "");
        write(dir, "cypress/e2e/smoke.cy.js", "");
        assert_eq!(
            command(dir, "src/App.jsx").as_deref(),
            Some("npx --no-install cypress run --spec cypress/e2e/smoke.cy.js")
        );
    }

    #[test]
    fn a_missing_browser_is_not_a_defect() {
        assert_eq!(
            could_not_start("Error: browserType.launch: Executable doesn't exist at /x/chrome"),
            Some("Playwright's browser is not installed")
        );
        let refused = "  1) home.spec.ts:2:1 › opens\n\n    \
             Error: page.goto: net::ERR_CONNECTION_REFUSED at http://localhost:5173/\n\n  1 failed\n";
        assert_eq!(
            could_not_start(refused),
            Some("the app's server is not running")
        );
        assert_eq!(
            could_not_start(
                "    Error: browserType.launch: \n    ╔═══╗\n    \
                 ║ Host system is missing dependencies to run browsers. ║"
            ),
            Some("Playwright's browser is missing system libraries")
        );
        // The server was there for the first spec.
        assert_eq!(
            could_not_start(&format!("{refused}  1 passed (2.1s)")),
            None
        );
        assert_eq!(
            could_not_start("Error: expect(locator).toBeVisible()"),
            None
        );
        assert_eq!(
            could_not_start(
                "    Error: expect(locator).toHaveText(expected) failed\n\n    \
                 Expected: \"net::ERR_CONNECTION_REFUSED\"\n    Received: \"ok\""
            ),
            None
        );
    }
}
