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
/// says something about this computer, not about the edit.
pub(crate) fn could_not_start(output: &str) -> Option<&'static str> {
    const SIGNS: [(&str, &str); 7] = [
        (
            "Executable doesn't exist",
            "Playwright's browser is not installed",
        ),
        (
            "Host system is missing dependencies",
            "Playwright's browser is missing system libraries",
        ),
        (
            "Cypress binary is missing",
            "Cypress's browser is not installed",
        ),
        (
            "No version of Cypress is installed",
            "Cypress's browser is not installed",
        ),
        (
            "Cypress failed to start",
            "Cypress can't start on this computer",
        ),
        (
            "Cypress failed to verify that your server is running",
            "the app's server is not running",
        ),
        // A server the config itself starts fails with its own message.
        ("ERR_CONNECTION_REFUSED", "the app's server is not running"),
    ];
    SIGNS
        .iter()
        .find(|(sign, _)| output.contains(sign))
        .map(|(_, why)| *why)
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
        assert_eq!(
            could_not_start("Error: expect(locator).toBeVisible()"),
            None
        );
    }
}
