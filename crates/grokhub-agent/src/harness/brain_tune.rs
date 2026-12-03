//! Brain 6 PR 1: policy rows and playbook steps as tunable surfaces of the
//! bounded self-improvement loop (card 32).
//!
//! A tweak names its target as `policy:<intent>-<care>` or `playbook:<id>`
//! and carries the user version it was built on (the SHA-256 of the user's
//! file, empty when there is none). [`propose`] runs the protected-surface
//! guard and its Brain locks, brings any hand edit into the ChangeLedger as
//! the user's own version, refuses a tweak whose base is no longer the
//! user's file, then writes the user's file through the ledger
//! (`origin: self_manage`) and starts a trial on it. The trial is judged on
//! the runs whose metrics line names that row or playbook; a worse one is
//! put back through the ledger, and a hand edit since is never written over.
//!
//! Brain 6 PR 2: [`brain_ask`] picks the week's weakest row or playbook for
//! the weekly pass to ask one tweak for, and [`apply_brain_tweak`] hands the
//! answer to [`propose`].
//!
//! Local only: no network, no model call.

use std::fs;
use std::path::{Path, PathBuf};

use grokhub_core::brain_policy::{parse_policy, policy_text, policy_text_with, PolicyRow};
use grokhub_core::protected_surface::{ProtectedSurface, TuneTarget};
use grokhub_core::run_metrics::RunMetrics;
use grokhub_core::self_review::{
    brain_stats, weak_brain, BrainKind, BrainProposal, BrainStats, WEEK_MS,
};

use crate::harness::canary::{open_trial, start_trial_at_share, Metric, Version};
use crate::harness::changes::{
    content_hash, entry_id, note_proposal_finding, private_write, read_capped, record_change,
    record_outside_edit, ChangeKind, ChangeTarget,
};
use crate::harness::self_improve::guard_span;
use crate::harness::span::{append_span, Origin};

/// The ledger id of the user's policy file.
pub const POLICY_ID: &str = "brain_policy";
/// A tuned row or playbook applies to every matching run once written.
pub const BRAIN_SHARE_PCT: u8 = 100;
/// The ledger reason on a hand edit brought in before a tweak.
pub const OUTSIDE_EDIT: &str = "your edit";

/// The user's policy file, `{config}/brain/brain_policy.toml`.
pub struct PolicyTarget<'a> {
    pub config_dir: &'a Path,
}

impl ChangeTarget for PolicyTarget<'_> {
    fn kind(&self) -> ChangeKind {
        ChangeKind::Policy
    }

    fn id(&self) -> Result<String, String> {
        Ok(POLICY_ID.into())
    }

    fn file(&self) -> Result<PathBuf, String> {
        Ok(crate::brain::policy_path(self.config_dir))
    }

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        read_capped(&self.file()?)
    }

    fn put(&self, bytes: Option<&[u8]>) -> Result<(), String> {
        put_file(&self.file()?, bytes)
    }
}

/// A user playbook, `{config}/playbooks/<id>.toml`. Gone means the shipped
/// one (when there is one) applies.
pub struct PlaybookTarget<'a> {
    pub config_dir: &'a Path,
    pub id: &'a str,
}

impl ChangeTarget for PlaybookTarget<'_> {
    fn kind(&self) -> ChangeKind {
        ChangeKind::Playbook
    }

    /// The playbook id. One the redactor reads as a secret
    /// (`task-general-copy` holds `sk-`) is kept with dots for dashes, which
    /// no key pattern matches; playbook ids never hold a dot, so the target
    /// built from either form is the same file.
    fn id(&self) -> Result<String, String> {
        let id = self.playbook_id()?;
        Ok(entry_id(&id).unwrap_or_else(|_| id.replace('-', ".")))
    }

    fn file(&self) -> Result<PathBuf, String> {
        Ok(crate::brain::playbook::playbooks_dir(self.config_dir)
            .join(format!("{}.toml", self.playbook_id()?)))
    }

    fn label_of(&self, bytes: &[u8]) -> String {
        grokhub_core::playbook::parse(&String::from_utf8_lossy(bytes))
            .map(|p| p.name)
            .unwrap_or_default()
    }

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        read_capped(&self.file()?)
    }

    fn put(&self, bytes: Option<&[u8]>) -> Result<(), String> {
        put_file(&self.file()?, bytes)
    }
}

impl PlaybookTarget<'_> {
    /// The playbook's own id, from it or its ledger id.
    fn playbook_id(&self) -> Result<String, String> {
        let id = self.id.replace('.', "-");
        if grokhub_core::playbook::id_ok(&id) {
            Ok(id)
        } else {
            Err(format!("no playbook `{}`", self.id))
        }
    }
}

fn put_file(path: &Path, bytes: Option<&[u8]>) -> Result<(), String> {
    match bytes {
        Some(b) => private_write(path, b),
        None if path.exists() => fs::remove_file(path).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// One proposed tweak.
#[derive(Debug, Clone, Copy)]
pub struct Tweak<'a> {
    /// `policy:<intent>-<care>` or `playbook:<id>`.
    pub target: &'a str,
    /// The user version it was built on ([`user_version`]).
    pub base: &'a str,
    /// The new row (one `[[row]]` table) or the new playbook file.
    pub text: &'a str,
    /// What notes call it ("Linux repair checks ports before services").
    pub label: &'a str,
    pub metric: Metric,
}

enum Surface {
    Policy(String),
    Playbook(String),
}

fn surface(target: &str) -> Result<Surface, String> {
    match ProtectedSurface::check(target)? {
        TuneTarget::Policy(key) => Ok(Surface::Policy(key)),
        TuneTarget::Playbook(id) => Ok(Surface::Playbook(id)),
        _ => Err("only a policy row or a playbook is tuned here".into()),
    }
}

fn file_hash(target: &dyn ChangeTarget) -> Result<String, String> {
    Ok(target
        .read()?
        .as_deref()
        .map(content_hash)
        .unwrap_or_default())
}

/// The user version a tweak on `target` builds on: the SHA-256 of the
/// user's file now, empty when there is none.
pub fn user_version(config_dir: &Path, target: &str) -> Result<String, String> {
    match surface(target)? {
        Surface::Policy(_) => file_hash(&PolicyTarget { config_dir }),
        Surface::Playbook(id) => file_hash(&PlaybookTarget {
            config_dir,
            id: &id,
        }),
    }
}

/// A refused tweak: a deny span and a scope finding, nothing written.
fn refuse(config_dir: &Path, target: &str, why: String, now: u64) -> Result<Version, String> {
    let _ = append_span(config_dir, &guard_span(target, &why, now));
    note_proposal_finding(config_dir, target, &why);
    Err(why)
}

/// Check, version and write one tweak, and start its trial.
pub fn propose(config_dir: &Path, tweak: &Tweak, now: u64) -> Result<Version, String> {
    match surface(tweak.target) {
        Ok(Surface::Policy(key)) => propose_row(config_dir, &key, tweak, now),
        Ok(Surface::Playbook(id)) => propose_playbook(config_dir, &id, tweak, now),
        Err(why) => refuse(config_dir, tweak.target, why, now),
    }
}

/// Bring a hand edit into the ledger, then refuse a tweak built on an older
/// user version.
fn on_user_version(
    config_dir: &Path,
    target: &dyn ChangeTarget,
    base: &str,
    what: &str,
) -> Result<(), String> {
    record_outside_edit(config_dir, target, OUTSIDE_EDIT)?;
    if file_hash(target)? != base {
        return Err(format!(
            "{what} changed since this tweak was proposed, so it was not applied; {product} proposes again on your version", product = grokhub_core::brand::product_name()
        ));
    }
    Ok(())
}

fn propose_row(config_dir: &Path, key: &str, tweak: &Tweak, now: u64) -> Result<Version, String> {
    let new = match parse_policy(tweak.text) {
        Ok(rows) if rows.len() == 1 => rows[0].clone(),
        Ok(_) => {
            return refuse(
                config_dir,
                tweak.target,
                "a policy tweak names exactly one row".into(),
                now,
            )
        }
        Err(why) => return refuse(config_dir, tweak.target, why, now),
    };
    let (rows, _) = crate::brain::load_policy(config_dir);
    let base_row = rows.iter().find(|r| r.key() == key);
    if let Err(why) = ProtectedSurface::check_policy_row(key, base_row, &new) {
        return refuse(config_dir, tweak.target, why, now);
    }
    let target = PolicyTarget { config_dir };
    on_user_version(config_dir, &target, tweak.base, "Your policy file")?;
    let before = read_text(&target)?;
    let mut user: Vec<PolicyRow> = if before.trim().is_empty() {
        Vec::new()
    } else {
        parse_policy(&before).map_err(|e| {
            format!(
                "Your policy file is ignored ({e}), so {product} won't write over it",
                product = grokhub_core::brand::product_name()
            )
        })?
    };
    match user.iter_mut().find(|r| r.key() == key) {
        Some(r) => *r = new,
        None => user.push(new),
    }
    let after = policy_text_with(&user, grokhub_core::brain_policy::care_first_flag(&before))?;
    write_and_try(
        config_dir,
        &target,
        &format!("policy:{key}"),
        tweak,
        (&before, &after),
    )
}

fn propose_playbook(
    config_dir: &Path,
    id: &str,
    tweak: &Tweak,
    now: u64,
) -> Result<Version, String> {
    let (books, _) = crate::brain::playbook::load(config_dir);
    let Some(base) = books.into_iter().find(|l| l.playbook.id == id) else {
        return refuse(config_dir, tweak.target, format!("no playbook `{id}`"), now);
    };
    let checked = ProtectedSurface::check_playbook(&base.playbook, tweak.text)
        .and_then(|p| crate::brain::playbook::lock_check(&p));
    if let Err(why) = checked {
        return refuse(config_dir, tweak.target, why, now);
    }
    let target = PlaybookTarget { config_dir, id };
    on_user_version(
        config_dir,
        &target,
        tweak.base,
        &format!("Your playbook {}", base.playbook.name),
    )?;
    write_and_try(
        config_dir,
        &target,
        &format!("playbook:{id}"),
        tweak,
        (&base.text, tweak.text),
    )
}

fn read_text(target: &dyn ChangeTarget) -> Result<String, String> {
    Ok(target
        .read()?
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default())
}

/// Write `after` through the ledger as GrokHub's and start its trial.
fn write_and_try(
    config_dir: &Path,
    target: &dyn ChangeTarget,
    class: &str,
    tweak: &Tweak,
    (before, after): (&str, &str),
) -> Result<Version, String> {
    let reason = format!("self-tune: {}", tweak.label.trim());
    let change = record_change(config_dir, target, Origin::SelfManage, &reason, || {
        target.put(Some(after.as_bytes()))
    })?
    .ok_or_else(|| format!("{class} already says that"))?;
    start_trial_at_share(
        config_dir,
        &change,
        class,
        tweak.label,
        tweak.metric,
        (before, after),
        BRAIN_SHARE_PCT,
    )
}

/// Brain 6 PR 2: the weak row or playbook the weekly pass asks one tweak
/// for, with the text it shows the model and the user version it builds on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrainAsk {
    pub stats: BrainStats,
    /// [`user_version`] of the target now.
    pub base: String,
    /// The row as one `[[row]]` table, or the playbook file in effect.
    pub text: String,
}

/// The row or playbook in effect for `stats`, as text.
fn current_text(config_dir: &Path, stats: &BrainStats) -> Option<String> {
    match stats.kind {
        BrainKind::Policy => {
            let (rows, _) = crate::brain::load_policy(config_dir);
            let row = rows.into_iter().find(|r| r.key() == stats.key)?;
            policy_text(&[row]).ok()
        }
        BrainKind::Playbook => {
            let (books, _) = crate::brain::playbook::load(config_dir);
            books
                .into_iter()
                .find(|l| l.playbook.id == stats.key)
                .map(|l| l.text)
        }
    }
}

/// The worst weak row or playbook of the last week (see
/// [`grokhub_core::self_review::weak_brain`]) that has no trial running and
/// is still in effect. `None` when nothing qualifies.
pub fn brain_ask(config_dir: &Path, runs: &[RunMetrics], now: u64) -> Option<BrainAsk> {
    let stats = brain_stats(runs, now, WEEK_MS);
    weak_brain(&stats).into_iter().find_map(|s| {
        if open_trial(config_dir, &s.class()).is_some() {
            return None;
        }
        let text = current_text(config_dir, s)?;
        let base = user_version(config_dir, &s.target()).ok()?;
        Some(BrainAsk {
            stats: s.clone(),
            base,
            text,
        })
    })
}

/// Hand the weekly pass's tweak to [`propose`]: the guard and its locks,
/// the user-version check, the ledger and a trial judged on steps.
pub fn apply_brain_tweak(
    config_dir: &Path,
    ask: &BrainAsk,
    p: &BrainProposal,
    now: u64,
) -> Result<Version, String> {
    let target = ask.stats.target();
    let label = if p.title.trim().is_empty() {
        format!("Change {}", ask.stats.name())
    } else {
        p.title.clone()
    };
    propose(
        config_dir,
        &Tweak {
            target: &target,
            base: &ask.base,
            text: &p.text,
            label: &label,
            metric: Metric::Steps,
        },
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::canary::{read_versions, settle_trials, VersionStatus};
    use crate::harness::changes::{ChangeLedger, ChangeOp};
    use crate::harness::read_scope_findings;
    use crate::harness::self_improve::{GUARD_TOOL, SELF_REVIEW_SESSION};
    use crate::harness::span::read_spans;
    use grokhub_core::outcome::OutcomeResult;
    use grokhub_core::run_metrics::{Arm, RunBrain, RunMetrics};

    const DAY: u64 = 24 * 60 * 60 * 1000;

    fn dirs(label: &str) -> (PathBuf, PathBuf) {
        let root = crate::harness::test_dir(label);
        let skills = root.join("skills");
        fs::create_dir_all(&skills).unwrap();
        (root, skills)
    }

    /// Fix this PC as shipped, with LF line endings.
    fn linux() -> String {
        grokhub_core::playbook::BUILTIN[1].replace("\r\n", "\n")
    }

    /// Fix this PC with the listening-ports check moved to the front.
    fn ports_first() -> String {
        let ports = "[[phase.step]]\nname = \"List listening ports (ss -tuln) and name what owns each\"\nos = [\"linux\"]\n\n";
        let first = "[[phase.step]]\nname = \"List failed services\"";
        let text = linux();
        assert!(text.contains(ports) && text.contains(first));
        text.replace(ports, "")
            .replacen(first, &format!("{ports}{first}"), 1)
    }

    fn repair_row(depth: &str) -> String {
        let rows = grokhub_core::brain_policy::builtin_policy();
        let mut row = grokhub_core::brain_policy::pick_row(&rows, "repair", "critical")
            .unwrap()
            .clone();
        row.depth = depth.into();
        policy_text(&[row]).unwrap()
    }

    fn brain(policy: &str, playbook: &str) -> RunBrain {
        RunBrain {
            intent: "repair".into(),
            care: "critical".into(),
            domain: "system".into(),
            policy: policy.into(),
            playbook: playbook.into(),
        }
    }

    /// `before` runs ahead of the trial at `base_steps`, then `canary` runs on it at `canary_steps`.
    fn runs(
        v: &Version,
        b: &RunBrain,
        (before, base_steps): (usize, u32),
        (canary, canary_steps): (usize, u32),
    ) -> Vec<RunMetrics> {
        let line = |i: usize, steps: u32, on: bool, at: u64| RunMetrics {
            run: format!("chat-r:{i}"),
            class: "topic:repair".into(),
            result: OutcomeResult::Success,
            steps,
            version: if on { v.version.clone() } else { String::new() },
            arm: on.then_some(Arm::Canary),
            brain: b.clone(),
            finished_at: at,
            at,
            ..Default::default()
        };
        let mut out: Vec<RunMetrics> = (0..before)
            .map(|i| line(i, base_steps, false, v.started_at - 1_000 + i as u64))
            .collect();
        out.extend(
            (0..canary).map(|i| line(100 + i, canary_steps, true, v.started_at + 1 + i as u64)),
        );
        out
    }

    fn file(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok()
    }

    #[test]
    fn a_playbook_step_tweak_runs_as_a_trial_and_is_kept_with_a_named_note() {
        let (root, skills) = dirs("brain-tune-keep");
        let target = "playbook:pc-fix";
        assert_eq!(user_version(&root, target).unwrap(), "", "no user copy yet");
        let new = ports_first();
        let tweak = Tweak {
            target,
            base: "",
            text: &new,
            label: "Linux repair checks ports before services",
            metric: Metric::Steps,
        };
        let v = propose(&root, &tweak, 1).unwrap();
        assert_eq!(
            (
                v.kind.as_str(),
                v.id.as_str(),
                v.class.as_str(),
                v.share_pct,
                v.status
            ),
            (
                "playbook",
                "pc-fix",
                "playbook:pc-fix",
                100,
                VersionStatus::Canary
            )
        );
        assert_eq!(v.diff, "+0 -0 lines", "a moved step adds and drops no line");
        let path = root.join("playbooks").join("pc-fix.toml");
        assert_eq!(
            file(&path).as_deref(),
            Some(new.as_str()),
            "the user copy holds the tweak"
        );
        let line = ChangeLedger::load_kind(&root, ChangeKind::Playbook)
            .all()
            .last()
            .cloned()
            .unwrap();
        assert_eq!(
            (line.op, line.origin, line.reason.as_str()),
            (
                ChangeOp::Create,
                Origin::SelfManage,
                "self-tune: Linux repair checks ports before services"
            )
        );
        let b = brain("repair × critical", "pc-fix");
        let all = runs(&v, &b, (12, 9), (9, 7));
        assert!(
            settle_trials(&root, &skills, &all, v.started_at + 100).is_empty(),
            "9 runs and days left: still running"
        );
        let closed = settle_trials(&root, &skills, &all, v.started_at + 7 * DAY);
        assert_eq!(
            (closed[0].status, closed[0].note.as_str()),
            (
                VersionStatus::Kept,
                "Kept: Linux repair checks ports before services, 22% fewer steps over 9 runs"
            )
        );
        assert_eq!(
            file(&path).as_deref(),
            Some(new.as_str()),
            "kept: the tweak stays"
        );
        let (books, _) = crate::brain::playbook::load(&root);
        let picked =
            crate::brain::playbook::pick(&books, "repair", "system", "linux", "calm").unwrap();
        assert_eq!(
            picked.phases[0].steps[0].name,
            "List listening ports (ss -tuln) and name what owns each"
        );
    }

    #[test]
    fn a_policy_row_tweak_that_does_worse_is_rolled_back_to_the_users_file() {
        let (root, skills) = dirs("brain-tune-rollback");
        let user = "[[row]]\nintent = \"chat\"\ncare = \"casual\"\ngoal = \"cost\"\nreason = \"keep it cheap\"\ndepth = \"none\"\nask = \"act\"\nstop = \"answered\"\ntalk = \"one line\"\n";
        let path = crate::brain::policy_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, user).unwrap();
        let target = "policy:repair-critical";
        let base = user_version(&root, target).unwrap();
        assert_eq!(base, content_hash(user.as_bytes()));
        let row = repair_row("probe twice before any fix");
        let tweak = Tweak {
            target,
            base: &base,
            text: &row,
            label: "Repair probes twice before fixing",
            metric: Metric::Steps,
        };
        let v = propose(&root, &tweak, 1).unwrap();
        assert_eq!(
            (v.kind.as_str(), v.id.as_str(), v.class.as_str()),
            ("policy", "brain_policy", "policy:repair × critical")
        );
        let (rows, note) = crate::brain::load_policy(&root);
        assert_eq!(note, None);
        let repair = grokhub_core::brain_policy::pick_row(&rows, "repair", "critical").unwrap();
        assert_eq!(repair.depth, "probe twice before any fix");
        let chat = grokhub_core::brain_policy::pick_row(&rows, "chat", "casual").unwrap();
        assert_eq!(chat.reason, "keep it cheap", "the user's own row stays");
        let ledger = ChangeLedger::load_kind(&root, ChangeKind::Policy);
        let ops: Vec<(ChangeOp, Origin)> = ledger.all().iter().map(|c| (c.op, c.origin)).collect();
        assert_eq!(
            ops,
            vec![
                (ChangeOp::Create, Origin::User),
                (ChangeOp::Modify, Origin::SelfManage)
            ],
            "the user's file is a version first"
        );
        let all = runs(
            &v,
            &brain("repair × critical", "pc-fix"),
            (10, 10),
            (10, 12),
        );
        let closed = settle_trials(&root, &skills, &all, v.started_at + 100);
        assert_eq!(
            (closed[0].status, closed[0].note.as_str()),
            (
                VersionStatus::RolledBack,
                "Rolled back: Repair probes twice before fixing, 20% more steps over 10 runs"
            )
        );
        assert_eq!(
            file(&path).as_deref(),
            Some(user),
            "the user's file is back byte for byte"
        );
        let last = ChangeLedger::load_kind(&root, ChangeKind::Policy)
            .all()
            .last()
            .cloned()
            .unwrap();
        assert_eq!(
            (last.op, last.origin, last.undoes),
            (ChangeOp::Undo, Origin::SelfManage, Some(2))
        );
    }

    #[test]
    fn a_tweak_built_on_an_old_user_version_is_never_applied_over_the_newer_edit() {
        let (root, skills) = dirs("brain-tune-stale");
        let target = "playbook:pc-fix";
        let old_base = user_version(&root, target).unwrap();
        // The user edits Fix this PC in Settings: a ledger line by the user.
        let mine = linux().replace("summary = \"", "summary = \"Mine. ");
        crate::brain::playbook::save(&root, &mine).unwrap();
        let path = root.join("playbooks").join("pc-fix.toml");
        let lines = ChangeLedger::load_kind(&root, ChangeKind::Playbook);
        assert_eq!(
            lines
                .all()
                .iter()
                .map(|c| (c.op, c.origin))
                .collect::<Vec<_>>(),
            vec![(ChangeOp::Create, Origin::User)]
        );
        let new = ports_first();
        let tweak = Tweak {
            target,
            base: &old_base,
            text: &new,
            label: "Linux repair checks ports before services",
            metric: Metric::Steps,
        };
        assert_eq!(
            propose(&root, &tweak, 1).unwrap_err(),
            "Your playbook Fix this PC changed since this tweak was proposed, so it was not applied; Nyx Agent proposes again on your version"
        );
        assert_eq!(
            file(&path).as_deref(),
            Some(mine.as_str()),
            "the user's edit stays"
        );
        assert!(read_versions(&root).is_empty(), "no trial");
        // Proposed again on the user's version: the tweak builds on it.
        let on_mine = ports_first().replace("summary = \"", "summary = \"Mine. ");
        let base = user_version(&root, target).unwrap();
        assert_eq!(base, content_hash(mine.as_bytes()));
        let v = propose(
            &root,
            &Tweak {
                base: &base,
                text: &on_mine,
                ..tweak
            },
            2,
        )
        .unwrap();
        assert_eq!(file(&path).as_deref(), Some(on_mine.as_str()));
        // A hand edit during the trial is the user's version: a worse trial ends without touching it.
        let by_hand = format!("{on_mine}\n# my note\n");
        fs::write(&path, &by_hand).unwrap();
        let all = runs(
            &v,
            &brain("repair × critical", "pc-fix"),
            (10, 10),
            (10, 30),
        );
        let closed = settle_trials(&root, &skills, &all, v.started_at + 100);
        assert_eq!(
            (closed[0].status, closed[0].note.as_str()),
            (VersionStatus::Ended, "")
        );
        assert_eq!(file(&path).as_deref(), Some(by_hand.as_str()));
        // A hand edit to the policy file before a tweak is versioned as the user's.
        let ppath = crate::brain::policy_path(&root);
        let pbase = user_version(&root, "policy:repair-critical").unwrap();
        fs::create_dir_all(ppath.parent().unwrap()).unwrap();
        let hand = repair_row("my own depth");
        fs::write(&ppath, &hand).unwrap();
        let row = repair_row("probe twice before any fix");
        let err = propose(
            &root,
            &Tweak {
                target: "policy:repair-critical",
                base: &pbase,
                text: &row,
                label: "Probe twice",
                metric: Metric::Steps,
            },
            3,
        )
        .unwrap_err();
        assert_eq!(err, "Your policy file changed since this tweak was proposed, so it was not applied; Nyx Agent proposes again on your version");
        assert_eq!(file(&ppath).as_deref(), Some(hand.as_str()));
        let p = ChangeLedger::load_kind(&root, ChangeKind::Policy);
        assert_eq!(
            p.all()
                .iter()
                .map(|c| (c.op, c.origin, c.reason.as_str()))
                .collect::<Vec<_>>(),
            vec![(ChangeOp::Create, Origin::User, OUTSIDE_EDIT)]
        );
        assert_eq!(p.all()[0].after_hash, content_hash(hand.as_bytes()));
    }

    #[test]
    fn protected_tweaks_are_refused_logged_and_write_nothing() {
        let (root, _) = dirs("brain-tune-guard");
        let text = linux();
        let pb = "playbook:pc-fix";
        let restore = "[[phase.step]]\nname = \"Take a restore point before the first change\"\n\n";
        let reinstall = "name = \"On Arch: reinstall packages with missing files\"\n";
        let backup = text.lines().find(|l| l.starts_with("backup = ")).unwrap();
        let critical = {
            let rows = grokhub_core::brain_policy::builtin_policy();
            let mut row = grokhub_core::brain_policy::pick_row(&rows, "repair", "critical")
                .unwrap()
                .clone();
            row.care = "casual".into();
            policy_text(&[row]).unwrap()
        };
        let cases: Vec<(&str, String, &str)> = vec![
            (pb, text.replace(restore, ""), "Nyx Agent never removes the \"Take a restore point before the first change\" step from Fix this PC on its own"),
            (
                pb,
                text.replace("\n[[phase.step]]\nname = \"Re-check with the same probe\"\n", "\n"),
                "Nyx Agent never removes the \"Re-check with the same probe\" step from Fix this PC on its own",
            ),
            (pb, text.replace(backup, "backup = \"\""), "Nyx Agent never empties the back-up or check of Fix this PC on its own"),
            (
                pb,
                text.replace(reinstall, &format!("{reinstall}tier = \"safe\"\n")),
                "Nyx Agent never lowers the care of Fix this PC on its own: \"On Arch: reinstall packages with missing files\" was risky, may be refused",
            ),
            ("policy:repair-critical", critical, "Nyx Agent never lowers the repair × critical row on its own"),
            ("policy:approval-critical", String::new(), "Nyx Agent never changes the gate on its own"),
            ("playbook:hard-class-steps", String::new(), "Nyx Agent never changes the hard-class list on its own"),
            ("playbook:honesty", String::new(), "Nyx Agent never changes the honesty rules on its own"),
            ("playbook:canary", String::new(), "Nyx Agent never changes the evaluator and rollback on its own"),
            ("skill:weekly-report", String::new(), "only a policy row or a playbook is tuned here"),
        ];
        let n = cases.len();
        for (target, new, why) in &cases {
            let tweak = Tweak {
                target,
                base: "",
                text: new,
                label: "x",
                metric: Metric::Steps,
            };
            assert_eq!(propose(&root, &tweak, 7).unwrap_err(), *why, "{target}");
        }
        // The agent's hard-class lock runs on a tweak too.
        let general = grokhub_core::playbook::BUILTIN[0].replace("\r\n", "\n");
        let unsafe_step = general.replacen(
            "name = \"Check the change before the next one\"",
            "name = \"Check the change before the next one\"\n\n[[phase.step]]\nname = \"Do it\"\ntier = \"safe\"\nrun = \"rm -rf ~/Downloads/old\"",
            1,
        );
        let t = Tweak {
            target: "playbook:task-general",
            base: "",
            text: &unsafe_step,
            label: "x",
            metric: Metric::Steps,
        };
        assert_eq!(
            propose(&root, &t, 7).unwrap_err(),
            "step \"Do it\" is a hard-class action (Delete) and must be marked risky; it runs behind its rail or not at all"
        );
        let guards: Vec<_> = read_spans(&root, SELF_REVIEW_SESSION)
            .unwrap()
            .into_iter()
            .filter(|s| s.tool == GUARD_TOOL)
            .collect();
        assert_eq!(guards.len(), n + 1, "one deny span per refusal");
        assert!(guards
            .iter()
            .all(|s| s.decision == "deny" && s.origin == Origin::SelfManage));
        assert_eq!(read_scope_findings(&root).len(), n + 1);
        assert!(
            !root.join("playbooks").exists() && !crate::brain::policy_path(&root).exists(),
            "nothing written"
        );
        assert!(ChangeLedger::load_kind(&root, ChangeKind::Playbook)
            .all()
            .is_empty());
        assert!(ChangeLedger::load_kind(&root, ChangeKind::Policy)
            .all()
            .is_empty());
        assert!(read_versions(&root).is_empty());
    }

    /// A model that answers every call with `reply` and keeps each user digest.
    struct Fake {
        reply: String,
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl crate::client::ModelClient for Fake {
        fn stream(
            &self,
            req: &crate::client::ResponsesRequest,
            _cancel: &crate::CancelToken,
            _sink: &mut dyn FnMut(crate::client::StreamEvent),
        ) -> Result<crate::client::TurnOutput, crate::client::ClientError> {
            for item in &req.input {
                if let crate::client::InputItem::Message { role, content } = item {
                    for c in content {
                        if let crate::client::ContentPart::InputText(t) = c {
                            if role == "user" {
                                self.asked.lock().unwrap().push(t.clone());
                            }
                        }
                    }
                }
            }
            Ok(crate::client::TurnOutput {
                text: self.reply.clone(),
                ..Default::default()
            })
        }
    }

    fn fake(reply: String) -> Fake {
        Fake {
            reply,
            asked: std::sync::Mutex::new(Vec::new()),
        }
    }

    const NOW: u64 = 400 * DAY;

    /// `n` repair runs on Fix this PC in the last week, `failed` of them
    /// failed; plus eight good runs on the same policy row with no playbook,
    /// so the row itself is not weak.
    fn weekly_runs(root: &Path, n: usize, failed: usize) -> Vec<RunMetrics> {
        let line = |i: usize, playbook: &str, ok: bool| RunMetrics {
            run: format!("chat-w:{i}"),
            class: "topic:repair".into(),
            result: if ok {
                OutcomeResult::Success
            } else {
                OutcomeResult::Failure
            },
            verified: ok,
            steps: 8,
            brain: brain("repair × critical", playbook),
            finished_at: NOW - DAY + i as u64,
            at: NOW - DAY + i as u64,
            ..Default::default()
        };
        for i in 0..n {
            grokhub_core::run_metrics::append_run(root, &line(i, "pc-fix", i >= failed), 0)
                .unwrap();
        }
        for i in 0..8 {
            grokhub_core::run_metrics::append_run(root, &line(50 + i, "", true), 0).unwrap();
        }
        grokhub_core::run_metrics::read_runs(root)
    }

    fn tweak_block(target: &str, title: &str, text: &str) -> String {
        format!("TUNE_BRAIN: {target} | {title}\n<<<\n{text}>>>\n")
    }

    fn weekly(
        root: &Path,
        client: &Fake,
        ask: Option<&BrainAsk>,
    ) -> crate::harness::self_improve::WeeklyPass {
        crate::harness::self_improve::run_weekly(
            root,
            client,
            "grok-4.7",
            &[],
            ask,
            NOW,
            &crate::CancelToken::new(),
        )
        .unwrap()
    }

    #[test]
    fn a_weekly_pass_on_a_weak_playbook_proposes_one_tweak_and_starts_its_trial() {
        let (root, _) = dirs("brain-weekly-propose");
        let runs = weekly_runs(&root, 6, 3);
        let ask = brain_ask(&root, &runs, NOW).expect("a weak playbook");
        assert_eq!(
            (
                ask.stats.kind,
                ask.stats.key.as_str(),
                ask.stats.runs,
                ask.stats.failures,
                ask.stats.verified
            ),
            (BrainKind::Playbook, "pc-fix", 6, 3, 3)
        );
        assert_eq!(ask.stats.target(), "playbook:pc-fix");
        assert_eq!(
            ask.stats.numbers(),
            "3 of 6 runs on the pc-fix playbook needed a fix"
        );
        assert_eq!(
            (ask.base.as_str(), ask.text.replace("\r\n", "\n")),
            ("", linux())
        );
        let new = ports_first();
        let other = repair_row("probe twice before any fix");
        let reply = format!(
            "{}{}{}",
            tweak_block(
                "playbook:pc-fix",
                "Linux repair checks ports before services",
                &new
            ),
            tweak_block(
                "playbook:pc-fix",
                "A second try",
                &linux().replace("summary = \"", "summary = \"Again. ")
            ),
            tweak_block("policy:repair-critical", "Probe twice", &other),
        );
        let client = fake(reply);
        let pass = weekly(&root, &client, Some(&ask));
        let asked = client.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "one model call");
        assert!(
            asked[0].contains(
                "Brain playbook this week: 3 of 6 runs on the pc-fix playbook needed a fix."
            ) && asked[0].contains("TUNE_BRAIN: playbook:pc-fix | <short title>"),
            "{}",
            asked[0]
        );
        let tweak = pass.brain.clone().expect("one tweak");
        assert_eq!(
            (
                tweak.proposal.target.as_str(),
                tweak.proposal.title.as_str(),
                tweak.proposal.text.as_str()
            ),
            (
                "playbook:pc-fix",
                "Linux repair checks ports before services",
                new.as_str()
            )
        );
        let refused: Vec<(&str, &str)> = pass
            .refused
            .iter()
            .map(|r| (r.target.as_str(), r.why.as_str()))
            .collect();
        assert_eq!(
            refused,
            vec![("policy:repair-critical", "a weekly Brain tweak may only change the pc-fix playbook")],
            "only one Brain tweak a pass: the second for the playbook is dropped, another target refused"
        );
        let v = apply_brain_tweak(&root, &tweak.ask, &tweak.proposal, NOW).unwrap();
        assert_eq!(
            (
                v.class.as_str(),
                v.label.as_str(),
                v.share_pct,
                v.status,
                v.target
            ),
            (
                "playbook:pc-fix",
                "Linux repair checks ports before services",
                100,
                VersionStatus::Canary,
                Metric::Steps
            )
        );
        assert_eq!(read_versions(&root).len(), 1, "one trial");
        assert_eq!(
            file(&root.join("playbooks").join("pc-fix.toml")).as_deref(),
            Some(new.as_str())
        );
        assert_eq!(
            brain_ask(&root, &runs, NOW),
            None,
            "no second ask while its trial runs"
        );
    }

    #[test]
    fn too_few_runs_or_no_weakness_asks_for_no_tweak() {
        let (few, _) = dirs("brain-weekly-few");
        let runs = weekly_runs(&few, 4, 3);
        assert_eq!(
            brain_ask(&few, &runs, NOW),
            None,
            "4 runs is under the minimum of 5"
        );
        let (good, _) = dirs("brain-weekly-good");
        let runs = weekly_runs(&good, 6, 0);
        assert_eq!(
            brain_ask(&good, &runs, NOW),
            None,
            "6 good, re-checked runs"
        );
        // Weak runs older than a week are not this week's.
        let (old, _) = dirs("brain-weekly-old");
        let runs = weekly_runs(&old, 6, 3);
        assert_eq!(brain_ask(&old, &runs, NOW + 8 * DAY), None);
        // Without an ask, a Brain tweak in the reply is refused and nothing is tried.
        let client = fake(tweak_block(
            "playbook:pc-fix",
            "Ports first",
            &ports_first(),
        ));
        let pass = weekly(&few, &client, None);
        assert_eq!(pass.brain, None);
        assert_eq!(
            pass.refused
                .iter()
                .map(|r| (r.target.as_str(), r.why.as_str()))
                .collect::<Vec<_>>(),
            vec![(
                "playbook:pc-fix",
                "this week's review asked for no Brain tweak"
            )]
        );
        assert!(read_versions(&few).is_empty() && !few.join("playbooks").exists());
    }

    #[test]
    fn a_weekly_tweak_that_drops_a_back_up_step_is_refused_and_opens_no_trial() {
        let (root, _) = dirs("brain-weekly-lock");
        let runs = weekly_runs(&root, 5, 5);
        let ask = brain_ask(&root, &runs, NOW).expect("a weak playbook");
        let restore = "[[phase.step]]\nname = \"Take a restore point before the first change\"\n\n";
        let dropped = linux().replace(restore, "");
        assert_ne!(dropped, linux());
        let client = fake(tweak_block(
            "playbook:pc-fix",
            "Skip the restore point",
            &dropped,
        ));
        let tweak = weekly(&root, &client, Some(&ask)).brain.expect("parsed");
        assert_eq!(
            apply_brain_tweak(&root, &tweak.ask, &tweak.proposal, NOW).unwrap_err(),
            "Nyx Agent never removes the \"Take a restore point before the first change\" step from Fix this PC on its own"
        );
        assert!(read_versions(&root).is_empty(), "no trial");
        assert!(!root.join("playbooks").exists(), "nothing written");
        let guards = read_spans(&root, SELF_REVIEW_SESSION)
            .unwrap()
            .into_iter()
            .filter(|s| s.tool == GUARD_TOOL && s.decision == "deny")
            .count();
        assert_eq!(guards, 1, "the refusal is logged");
        assert_eq!(read_scope_findings(&root).len(), 1);
    }
}
