//! What a run of the scripted suite found, as JSON that repeats exactly from
//! one run to the next: no paths, times or ids that change.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How a case came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Pass,
    Fail,
}

/// The counts behind one outcome.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Observed {
    /// Model calls the lead made.
    pub calls: u32,
    /// Calls after the first final reply of each turn.
    pub extra_calls: u32,
    /// Test runs the stand-in toolchains saw, by the model or the harness.
    pub test_runs: u32,
    pub helpers: u32,
    pub compactions: u32,
    pub stop_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseReport {
    pub id: String,
    pub area: String,
    pub finding: String,
    pub fix: String,
    pub recorded: Outcome,
    pub outcome: Outcome,
    /// The expectations that did not hold, by their index in the case.
    pub missed: Vec<usize>,
    pub observed: Observed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub passed: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub total: Tally,
    pub areas: BTreeMap<String, Tally>,
    /// Recorded as passing and failing now. These fail the suite.
    pub regressed: Vec<String>,
    /// Recorded as failing and passing now. These never fail the suite, so a
    /// fix that lands beside it can't break it; the fix records `pass`.
    pub improved: Vec<String>,
    pub cases: Vec<CaseReport>,
}

impl Tally {
    fn add(&mut self, outcome: Outcome) {
        self.total += 1;
        if outcome == Outcome::Pass {
            self.passed += 1;
        }
    }
}

impl Report {
    pub fn of(mut cases: Vec<CaseReport>) -> Self {
        cases.sort_by(|a, b| a.id.cmp(&b.id));
        let mut total = Tally::default();
        let mut areas: BTreeMap<String, Tally> = BTreeMap::new();
        let (mut regressed, mut improved) = (Vec::new(), Vec::new());
        for case in &cases {
            total.add(case.outcome);
            areas
                .entry(case.area.clone())
                .or_default()
                .add(case.outcome);
            match (case.recorded, case.outcome) {
                (Outcome::Pass, Outcome::Fail) => regressed.push(case.id.clone()),
                (Outcome::Fail, Outcome::Pass) => improved.push(case.id.clone()),
                _ => {}
            }
        }
        Self {
            total,
            areas,
            regressed,
            improved,
            cases,
        }
    }

    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(self).expect("report serializes");
        json.push('\n');
        json
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(id: &str, recorded: Outcome, outcome: Outcome) -> CaseReport {
        CaseReport {
            id: id.into(),
            area: "finish".into(),
            finding: "B1".into(),
            fix: "F1".into(),
            recorded,
            outcome,
            missed: Vec::new(),
            observed: Observed::default(),
        }
    }

    #[test]
    fn only_a_lost_pass_is_a_regression() {
        use Outcome::{Fail, Pass};
        let report = Report::of(vec![
            case("d", Pass, Pass),
            case("c", Fail, Pass),
            case("b", Pass, Fail),
            case("a", Fail, Fail),
        ]);
        assert_eq!(report.regressed, ["b"]);
        assert_eq!(report.improved, ["c"]);
        assert_eq!(
            report.areas["finish"],
            Tally {
                passed: 2,
                total: 4
            }
        );
        assert_eq!(report.cases[0].id, "a");
        assert!(report.to_json().contains("\"recorded\": \"fail\""));
    }
}
