//! The shell's Pulse digest and offer writer: parity with the cabin's
//! start-my-day brief, weekly systems brief, weekly recap, daily drop,
//! release radar, hobby learning paths, repeated-ask offers and one-time
//! helper offers.
//!
//! Every builder lives in `nyx_core`; this module is the shell's glue.
//! It runs from the feed clock (one call in `pulse_feed::tick`), with or
//! without a model client, behind the scheduler lease: while the cabin's
//! lease is fresh the shell writes nothing, and each digest reads the same state file the cabin writes, so
//! a slot the cabin already filled is skipped here. Settings are the
//! cabin's own `app.json` keys, read and patched through
//! `nyx_core::app_json`, so both apps share one set of switches.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nyx_core::app_json;
use nyx_core::ask_offers::{self as ao, AskOfferLedger, AskOfferSettings};
use nyx_core::daily_drop::DailyDropSettings;
use nyx_core::governor::{self, DailyDropRefreshCtx};
use nyx_core::hobby_paths::{self as hp, HobbyPathSettings};
use nyx_core::organs::LocalClock;
use nyx_core::pulse_sources::{self as ps};
use nyx_core::release_radar::{self as rr};
use nyx_core::scheduler_lease::{read_lease, shell_may_fire};
use nyx_core::update_feed::{self as feed, UpdateCard, UpdateKind, UpdateStatus};
use nyx_core::{day_brief as db, systems_brief as sb, week_recap as wr};

use crate::pulse_feed;

/// One run's shared inputs: the config dir, the fixed instant, the local
/// clock built from the page's reported offset, and the local day key.
struct Ctx {
    config_dir: PathBuf,
    now: u64,
    clock: LocalClock,
    day: String,
    quiet: bool,
}

/// The cabin's digest switches, read from `app.json`.
#[derive(Debug, Clone, Default)]
struct Switches {
    daily_drop: DailyDropSettings,
    ask_offers: AskOfferSettings,
    hobby_paths: HobbyPathSettings,
    helper_dismissed: Vec<String>,
    downloads_tidy: bool,
    dream_hour: u32,
    skill_curator: nyx_core::SkillCuratorSettings,
}

fn switches(config_dir: &Path) -> Switches {
    let map = app_json::read(config_dir).unwrap_or_default();
    let get = |key: &str| map.get(key).cloned();
    let mut out = Switches {
        daily_drop: get("dailyDrop")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_else(DailyDropSettings::all_on),
        ask_offers: get("askOffers")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        hobby_paths: get("hobbyPaths")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        helper_dismissed: get("helperOffersDismissed")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        downloads_tidy: get("downloadsTidy")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        dream_hour: get("dreamHour")
            .and_then(|v| v.as_u64())
            .map(|h| h.min(23) as u32)
            .unwrap_or(3),
        skill_curator: nyx_core::SkillCuratorSettings::from_app_value(
            map.get(nyx_core::SKILL_CURATOR_SETTINGS_KEY),
        ),
    };
    if map.get("dreamHour").is_none() {
        out.dream_hour = 3;
    }
    out
}

/// Local day key (`YYYY-MM-DD`) for a local-clock day count (days since the
/// Unix epoch, already offset). Civil-from-days algorithm.
fn day_key(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn local_day(now_ms: u64, offset_min: i32) -> String {
    let local = (now_ms / 60_000) as i64 + i64::from(offset_min);
    day_key(local.div_euclid(1440))
}

fn local_utc_offset(config_dir: &Path) -> i32 {
    // Prefer the live window/OS offset (learning hub) over a stale Pulse
    // file, so ask offers use local time before Pulse is ever opened.
    if nyx_core::learn::hub::offset_known() {
        return nyx_core::learn::hub::utc_offset_min();
    }
    crate::pulse_feed::state(config_dir)
        .utc_offset_min
        .or_else(crate::scheduler::utc_offset)
        .unwrap_or_else(crate::scheduler::os_offset)
}

fn build_ctx(config_dir: &Path, now: u64) -> Ctx {
    let offset = local_utc_offset(config_dir);
    let clock = nyx_core::LocalClock::at_offset(now, offset);
    let day = local_day(now, offset);
    let behavior = crate::settings::load(config_dir).behavior;
    let quiet = !behavior.quiet_start.is_empty()
        && !behavior.quiet_end.is_empty()
        && nyx_core::quiet_hours_active(
            &nyx_core::pulse_writer::local_hm(now, offset),
            &behavior.quiet_start,
            &behavior.quiet_end,
        );
    Ctx {
        config_dir: config_dir.to_path_buf(),
        now,
        clock,
        day,
        quiet,
    }
}

fn category_scores(config_dir: &Path) -> Vec<(String, i32, bool)> {
    let reactions = nyx_core::reactions::load(&config_dir.join(nyx_core::reactions::FILE_NAME));
    reactions
        .categories
        .iter()
        .map(|(k, v)| (k.clone(), v.score, v.quiet))
        .collect()
}

fn memory_context(ctx: &Ctx) -> nyx_core::pulse::PulseMemoryContext {
    let store = nyx_core::amr::AmrStore::at(ctx.config_dir.join("amr"));
    nyx_core::pulse::PulseMemoryContext::from_store(&store, ctx.now)
}

fn cards(ctx: &Ctx) -> Vec<UpdateCard> {
    crate::pulse::cards(&ctx.config_dir).unwrap_or_default()
}

fn post(ctx: &Ctx, card: UpdateCard) -> bool {
    crate::pulse::add_post(&ctx.config_dir, card).unwrap_or(false)
}

/// Post a digest card the way the cabin does: the prior live card for the
/// same source (or source prefix) goes away first, then the new one lands.
fn post_digest(ctx: &Ctx, card: UpdateCard, prefix: Option<&str>, exact: Option<&str>) -> bool {
    crate::pulse::post_digest(&ctx.config_dir, card, prefix, exact).unwrap_or(false)
}

/// Whether a scheduled pass may run now: outside quiet hours, on the clock
/// the digests use, and with no other app holding the lease.
pub fn ready(config_dir: &Path, now: u64) -> bool {
    shell_may_fire(read_lease(config_dir).as_ref(), std::process::id(), now)
        && !build_ctx(config_dir, now).quiet
}

/// One feed-clock pass over every digest and offer. Returns how many cards
/// were posted. The lease is the first gate: a fresh cabin lease means the
/// cabin is the active app and the shell stays out of the way.
pub fn run_due(config_dir: &Path, now: u64) -> usize {
    if !shell_may_fire(read_lease(config_dir).as_ref(), std::process::id(), now) {
        return 0;
    }
    let ctx = build_ctx(config_dir, now);
    let sw = switches(config_dir);
    let mut posted = 0;
    posted += day_brief(&ctx);
    posted += systems_brief(&ctx, &sw);
    posted += skill_curator_weekly(&ctx, &sw);
    posted += week_recap(&ctx);
    posted += daily_drop(&ctx, &sw);
    posted += release_radar(&ctx);
    posted += hobby_paths(&ctx, &sw);
    posted += ask_offers(&ctx, &sw);
    posted += helper_offers(&ctx, &sw);
    posted
}

// ---------------------------------------------------------------------------
// Shared digest state files. The cabin owns the formats; the shell reads
// and writes the same keys so either app can fill a slot and the other
// sees it as filled.

fn load_map(path: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_map(path: &Path, map: &serde_json::Map<String, serde_json::Value>) {
    if let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(map.clone())) {
        let _ = std::fs::write(path, text);
    }
}

fn map_str(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    map.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn set_str(map: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: &str) {
    map.insert(
        key.to_string(),
        serde_json::Value::String(value.to_string()),
    );
}

fn set_u64(map: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: u64) {
    map.insert(key.to_string(), serde_json::json!(value));
}

// ---------------------------------------------------------------------------
// Start-my-day brief.

#[derive(Clone, Copy)]
enum Gather {
    Watchers,
    GameNews,
    Prints,
    Backups,
}

impl Gather {
    fn matches(self, card: &UpdateCard) -> bool {
        match self {
            Self::Watchers => nyx_core::nudge_watchers::is_nudge_watcher_card(card),
            Self::GameNews => is_game_news_card(card),
            Self::Prints => {
                card.source_id.starts_with("print:") || card.source_id.starts_with("printer:")
            }
            Self::Backups => {
                card.source_id.starts_with("backup:") || card.source_id.starts_with("backup-nudge:")
            }
        }
    }

    fn default_category(self) -> &'static str {
        match self {
            Self::Watchers => db::DayBriefSection::Watcher.default_category(),
            Self::GameNews => db::DayBriefSection::GameNews.default_category(),
            Self::Prints => db::DayBriefSection::Print.default_category(),
            Self::Backups => db::DayBriefSection::Backup.default_category(),
        }
    }
}

fn is_game_news_card(card: &UpdateCard) -> bool {
    if card.source_id.starts_with("source:steam-wishlist:") {
        return true;
    }
    if let Some((cat, _)) = nyx_core::reactions::card_category_tag(card) {
        if cat == "game news" {
            return true;
        }
    }
    card.pulse
        .source_name
        .as_deref()
        .is_some_and(|n| n.ends_with(" on Steam"))
}

fn gather_cards(all: &[UpdateCard], kind: Gather, now: u64) -> Vec<db::DayBriefSeed> {
    let mut out = Vec::new();
    for card in all {
        if !nyx_core::pulse::pulse_visible(card, now) || !kind.matches(card) {
            continue;
        }
        let title = card.title.trim();
        if title.is_empty() {
            continue;
        }
        let body = card.body.clone().unwrap_or_default();
        let prompt = card
            .prompt
            .clone()
            .filter(|p| !p.trim().is_empty())
            .or_else(|| card.details.clone())
            .unwrap_or_else(|| format!("Look into: {title}"));
        let category = nyx_core::reactions::card_category_tag(card)
            .map(|(c, _)| c)
            .unwrap_or_else(|| kind.default_category().to_string());
        out.push(db::DayBriefSeed::new(title, body, prompt, category).from_card(card.id.clone()));
    }
    out
}

fn day_brief(ctx: &Ctx) -> usize {
    let path = ctx.config_dir.join(db::FILE_NAME);
    let mut state = load_map(&path);
    let rhythm = nyx_core::rhythm::load(&ctx.config_dir.join(nyx_core::rhythm::FILE_NAME));
    if !db::day_brief_due(
        map_str(&state, "lastDay").as_deref(),
        &ctx.day,
        &ctx.clock,
        rhythm.usually_active(ctx.clock.hour),
        rhythm.brief_hour,
        rhythm.enough(),
    ) {
        return 0;
    }
    let all = cards(ctx);
    let memory = memory_context(ctx);
    let next_step = memory.continue_learning_entries.first().map(|(cat, goal)| {
        let title = nyx_core::pulse::clip_label(goal, 70);
        db::DayBriefSeed::new(
            title,
            format!("Active continue-learning thread ({cat}): {goal}"),
            format!("Continue learning ({cat}): {goal}"),
            db::DayBriefSection::NextStep.default_category(),
        )
    });
    let input = db::DayBriefInputs {
        day_key: ctx.day.clone(),
        generated_at: ctx.now,
        resume: None,
        watchers: gather_cards(&all, Gather::Watchers, ctx.now),
        game_news: gather_cards(&all, Gather::GameNews, ctx.now),
        prints: gather_cards(&all, Gather::Prints, ctx.now),
        backups: gather_cards(&all, Gather::Backups, ctx.now),
        next_step,
        category_scores: category_scores(&ctx.config_dir),
        tone: db::BriefTone::from(&nyx_core::personality::nyx()),
    };
    let brief = db::build_brief(&input);
    let md = brief.render();
    set_str(&mut state, "lastDay", &ctx.day);
    set_str(&mut state, "latestDay", &brief.day_key);
    set_str(&mut state, "latestMd", &md);
    set_u64(&mut state, "latestAt", ctx.now);
    let taps: Vec<serde_json::Value> = brief
        .one_taps()
        .into_iter()
        .map(|(label, prompt, card)| {
            serde_json::json!({"label": label, "prompt": prompt, "card": card})
        })
        .collect();
    state.insert("latestTaps".to_string(), serde_json::Value::Array(taps));
    save_map(&path, &state);
    let mut card = feed::digest_card(
        &brief.source_id(),
        db::CARD_TITLE,
        &brief.card_body(),
        ctx.now,
    );
    card.details = Some(md);
    card.body = Some(brief.card_body());
    card.pulse.report = Some(brief.card_report());
    card.prompt = brief.primary_prompt();
    card.pulse.because = Some("Start my day brief".into());
    nyx_core::hold_if_quiet(&mut card, ctx.quiet);
    post_digest(ctx, card, Some(db::CARD_SOURCE_PREFIX), None) as usize
}

// ---------------------------------------------------------------------------
// Weekly systems brief.

fn systems_brief(ctx: &Ctx, sw: &Switches) -> usize {
    let path = ctx.config_dir.join("systems_brief.json");
    let mut state = load_map(&path);
    if !sb::systems_brief_due(
        map_str(&state, "lastDay").as_deref(),
        &ctx.day,
        &ctx.clock,
        sw.dream_hour,
    ) {
        return 0;
    }
    let outcomes = nyx_core::outcome::read_outcomes(&ctx.config_dir);
    let skill_stats = nyx_core::self_review::skill_stats(&outcomes, ctx.now, sb::week_ms());
    let autos = crate::automations::load(&ctx.config_dir).unwrap_or_default();
    let automation_health: Vec<String> = autos
        .iter()
        .filter_map(nyx_core::automation_health_line)
        .collect();
    let all = cards(ctx);
    let digest_titles: Vec<String> = all
        .iter()
        .filter(|c| c.kind == UpdateKind::Digest)
        .map(|c| c.title.clone())
        .collect();
    let open_decisions: Vec<String> = crate::journal::load(&ctx.config_dir)
        .map(|page| page.active.into_iter().map(|q| q.question).collect())
        .unwrap_or_default();
    let memory = memory_context(ctx);
    let mut progress_wins: Vec<String> = memory
        .continue_learning_entries
        .iter()
        .take(3)
        .map(|(cat, goal)| format!("Continue learning [{cat}]: {goal}"))
        .collect();
    progress_wins.extend(memory.learned_insights.iter().take(4).cloned());
    let input = sb::BriefInputs {
        day: ctx.day.clone(),
        generated_at: ctx.now,
        skill_stats,
        failed_services: Vec::new(),
        services_checked: 0,
        cabin_update: None,
        automation_health,
        digest_titles,
        last_dream: None,
        progress_wins,
        blocked: Vec::new(),
        open_decisions,
    };
    let brief = sb::build_brief(&input);
    let md = brief.render();
    set_str(&mut state, "lastDay", &ctx.day);
    set_str(&mut state, "latestDay", &brief.day);
    set_str(&mut state, "latestMd", &md);
    set_u64(&mut state, "latestAt", ctx.now);
    save_map(&path, &state);
    let mut card = feed::digest_card(
        &brief.source_id(),
        sb::CARD_TITLE,
        &brief.card_body(),
        ctx.now,
    );
    card.details = Some(md);
    card.body = Some(brief.card_body());
    card.pulse.report = Some(brief.card_report());
    nyx_core::hold_if_quiet(&mut card, ctx.quiet);
    post_digest(ctx, card, None, Some(&brief.source_id())) as usize
}

// ---------------------------------------------------------------------------
// Weekly skill curator report (archive stale self-made skills when enabled).

fn skill_curator_weekly(ctx: &Ctx, sw: &Switches) -> usize {
    if !sw.skill_curator.enabled {
        return 0;
    }
    let store = nyx_core::load_store(&ctx.config_dir);
    if !nyx_core::curator_report_due(
        (!store.last_report_day.is_empty()).then_some(store.last_report_day.as_str()),
        &ctx.day,
        &ctx.clock,
        sw.dream_hour,
    ) {
        return 0;
    }
    let Some(report) = nyx_agent::skill_curator::weekly_pass(&ctx.config_dir, &ctx.day, ctx.now)
    else {
        return 0;
    };
    let md = report.render();
    let mut card = feed::digest_card(
        &report.source_id(),
        nyx_core::SKILL_CURATOR_CARD_TITLE,
        &report.card_body(),
        ctx.now,
    );
    card.details = Some(md);
    card.body = Some(report.card_body());
    nyx_core::hold_if_quiet(&mut card, ctx.quiet);
    post_digest(ctx, card, Some(nyx_core::SKILL_CURATOR_CARD_PREFIX), None) as usize
}

// ---------------------------------------------------------------------------
// Weekly "your week" recap.

fn week_recap(ctx: &Ctx) -> usize {
    let path = ctx.config_dir.join(wr::FILE_NAME);
    let mut state = load_map(&path);
    let week_key = wr::week_key_from_day(&ctx.day, ctx.clock.weekday);
    let rhythm = nyx_core::rhythm::load(&ctx.config_dir.join(nyx_core::rhythm::FILE_NAME));
    if !wr::week_recap_due(
        map_str(&state, "lastWeek").as_deref(),
        &week_key,
        &ctx.clock,
        rhythm.usually_active(ctx.clock.hour),
        rhythm.brief_hour,
        rhythm.enough(),
    ) {
        return 0;
    }
    let games: Vec<wr::GamePlayed> = match nyx_core::steam::detect_root() {
        Some(root) => {
            let library = nyx_core::steam::read_library(&root);
            let rows: Vec<(String, u64, u64)> = library
                .iter()
                .map(|g| (g.name.clone(), g.last_played, g.playtime_min))
                .collect();
            wr::games_from_library(&rows, ctx.now)
        }
        None => Vec::new(),
    };
    let outcomes = nyx_core::outcome::read_outcomes(&ctx.config_dir);
    let top_tasks = wr::top_tasks_from_outcomes(&outcomes, ctx.now);
    let scores = category_scores(&ctx.config_dir);
    let top_cat = wr::top_reaction_category(&scores);
    let suggestion = wr::suggest_next(
        top_cat.as_deref(),
        top_tasks.first().map(|t| t.label.as_str()),
    );
    let memory = memory_context(ctx);
    let mut learned = nyx_core::learn::hub::score_lines(ctx.now);
    for (cat, goal) in &memory.continue_learning_entries {
        if learned.len() >= wr::LEARNED_CAP {
            break;
        }
        learned.push(format!("Continue learning [{cat}]: {goal}"));
    }
    for insight in &memory.learned_insights {
        if learned.len() >= wr::LEARNED_CAP {
            break;
        }
        learned.push(insight.clone());
    }
    let input = wr::WeekRecapInputs {
        week_key: week_key.clone(),
        generated_at: ctx.now,
        games,
        projects: Vec::new(),
        prints_made: None,
        disk_freed_bytes: None,
        top_tasks,
        suggestion,
        learned,
        tone: wr::RecapTone::from(&nyx_core::personality::nyx()),
    };
    let recap = wr::build_recap(&input);
    let md = recap.render();
    set_str(&mut state, "lastWeek", &week_key);
    set_str(&mut state, "latestWeek", &recap.week_key);
    set_str(&mut state, "latestMd", &md);
    set_u64(&mut state, "latestAt", ctx.now);
    save_map(&path, &state);
    let mut card = feed::digest_card(
        &recap.source_id(),
        wr::CARD_TITLE,
        &recap.card_body(),
        ctx.now,
    );
    card.details = Some(md);
    card.body = Some(recap.card_body());
    card.pulse.report = Some(recap.card_report());
    nyx_core::hold_if_quiet(&mut card, ctx.quiet);
    post_digest(ctx, card, Some(wr::CARD_SOURCE_PREFIX), None) as usize
}

// ---------------------------------------------------------------------------
// Daily drop: the governor's overnight pick from ranked local source rows.
// The ranking reads the same `pulse-sources` cache the feed writer keeps.

fn daily_drop(ctx: &Ctx, sw: &Switches) -> usize {
    if !sw.daily_drop.active() {
        return 0;
    }
    let path = ctx.config_dir.join("daily_drop.json");
    let mut file = load_map(&path);
    let mut ledger: nyx_core::daily_drop::DailyDropLedger = file
        .get("ledger")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let cache = ps::load_cache(&ctx.config_dir.join(ps::CACHE_FILE));
    let items: Vec<ps::SourceItem> = cache
        .entries
        .values()
        .flat_map(|e| e.items.iter().cloned())
        .collect();
    let _ = crate::pulse_feed::sync_memory_interests(&ctx.config_dir, ctx.now);
    let profile = nyx_core::interests::load(&ctx.config_dir.join(nyx_core::interests::FILE_NAME));
    let ranked = ps::rank_with(
        &items,
        &profile,
        &cache.source_bias,
        &cache.source_posts,
        ctx.now,
    );
    let last_run_day = map_str(&file, "lastRunDay");
    let out = governor::daily_drop_refresh(DailyDropRefreshCtx {
        settings: &sw.daily_drop,
        ranked: &ranked,
        ledger: &mut ledger,
        last_run_day: last_run_day.as_deref(),
        today: &ctx.day,
        clock: &ctx.clock,
        night_hour: sw.dream_hour,
        now_ms: ctx.now,
    });
    let mut posted = 0;
    for card in out.cards {
        posted += post(ctx, card) as usize;
    }
    if out.mark_day.is_some() || posted > 0 {
        if let Ok(value) = serde_json::to_value(&ledger) {
            file.insert("ledger".to_string(), value);
        }
        if let Some(day) = &out.mark_day {
            set_str(&mut file, "lastRunDay", day);
        }
        save_map(&path, &file);
    }
    posted
}

// ---------------------------------------------------------------------------
// Release radar: a daily Steam store scan for DLC and sequels of owned and
// wishlisted games, plus the "out today" reminders the cabin posts.

fn release_radar(ctx: &Ctx) -> usize {
    release_radar_with(ctx, pulse_feed::net().as_ref(), || {
        nyx_core::steam::detect_root()
            .map(|root| nyx_core::steam::read_library(&root))
            .unwrap_or_default()
    })
}

fn release_radar_with(
    ctx: &Ctx,
    net: &dyn pulse_feed::Net,
    games: impl FnOnce() -> Vec<nyx_core::steam::SteamGame>,
) -> usize {
    let mut radar = rr::load(&ctx.config_dir);
    let mut posted = 0;
    // Reminders that came due post even between scans, like the cabin's.
    if !radar.reminders.is_empty() {
        let due = radar.take_due(ctx.now);
        if !due.is_empty() {
            let _ = rr::save(&ctx.config_dir, &radar);
            for (id, r) in &due {
                posted += post(ctx, rr::out_today_card(*id, r, ctx.now)) as usize;
            }
        }
    }
    if !radar.due(ctx.now) {
        return posted;
    }
    let mut games = games();
    games.sort_by_key(|g| std::cmp::Reverse(g.playtime_min));
    let owned: BTreeSet<u32> = games.iter().map(|g| g.app_id).collect();
    let library: Vec<(u32, String)> = games.into_iter().map(|g| (g.app_id, g.name)).collect();
    let wishlist = nyx_core::steam_wishlist::load(&ctx.config_dir);
    let wished: Vec<(u32, String)> = wishlist
        .apps
        .iter()
        .filter(|(_, seen)| !seen.name.is_empty())
        .map(|(id, seen)| (*id, seen.name.clone()))
        .collect();
    let seeds = rr::interleave_seeds(library, wished);
    let (batch, next_seed) = radar.seed_batch(&seeds);
    radar.last_check_ms = ctx.now;
    let _ = rr::save(&ctx.config_dir, &radar);
    if batch.is_empty() {
        return posted;
    }
    // The store answers JSON, which `page` refuses.
    let mut get = |url: &str| {
        let req = ps::SourceReq {
            kind: ps::SourceKind::Rss,
            url: url.to_string(),
            name: rr::SOURCE_NAME.to_string(),
            topic: None,
        };
        match net.source(&req, None) {
            ps::Fetched::Body { body, .. } => Ok(body),
            ps::Fetched::NotModified => Err("no reply".to_string()),
            ps::Fetched::Failed(why) => Err(why),
        }
    };
    let found = match rr::scan(&batch, &owned, &mut get) {
        Ok(found) => found,
        Err(_) => return posted,
    };
    let mut radar = rr::load(&ctx.config_dir);
    if !radar.on {
        return posted;
    }
    radar.next_seed = next_seed;
    let cache = ps::load_cache(&ctx.config_dir.join(ps::CACHE_FILE));
    let bias = cache.source_bias.get(rr::SOURCE_NAME).copied().unwrap_or(0);
    let fresh = radar.fresh(found, rr::posts_allowed(bias));
    let _ = rr::save(&ctx.config_dir, &radar);
    for u in &fresh {
        posted += post(ctx, u.radar_card(ctx.now)) as usize;
    }
    posted
}

// ---------------------------------------------------------------------------
// Hobby learning paths (Know me opt-in).

fn hobby_paths(ctx: &Ctx, sw: &Switches) -> usize {
    if !sw.hobby_paths.any_on() {
        return 0;
    }
    let path = ctx.config_dir.join(hp::FILE_NAME);
    let mut ledger = hp::load_ledger(&path);
    let know_me = nyx_core::know_me::load_tags(&ctx.config_dir);
    let out = hp::tick(hp::TickInput {
        settings: &sw.hobby_paths,
        ledger: &mut ledger,
        know_me: &know_me,
        focus_process: None,
        today: &ctx.day,
        now_ms: ctx.now,
    });
    let _ = hp::save_ledger(&path, &ledger);
    let mut posted = 0;
    for mut card in out.cards {
        nyx_core::hold_if_quiet(&mut card, ctx.quiet);
        posted += post(ctx, card) as usize;
    }
    posted
}

// ---------------------------------------------------------------------------
// Repeated-ask automate offers.

const ASK_OFFER_SURFACE: &str = "pulse_ask_offer";

fn load_ask_ledger(config_dir: &Path) -> AskOfferLedger {
    std::fs::read_to_string(config_dir.join(ao::LEDGER_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_ask_ledger(config_dir: &Path, ledger: &AskOfferLedger) {
    if let Ok(text) = serde_json::to_string_pretty(ledger) {
        let _ = std::fs::write(config_dir.join(ao::LEDGER_FILE), text);
    }
}

fn surface_dedup_path(config_dir: &Path) -> PathBuf {
    config_dir.join(nyx_core::surface_dedup::FILE_NAME)
}

fn load_surface_dedup(config_dir: &Path) -> nyx_core::surface_dedup::SurfaceDedupLedger {
    nyx_core::surface_dedup::SurfaceDedupLedger::load(&surface_dedup_path(config_dir))
}

fn save_surface_dedup(config_dir: &Path, ledger: &nyx_core::surface_dedup::SurfaceDedupLedger) {
    let _ = ledger.save(&surface_dedup_path(config_dir));
}

/// Record a dismissal in the shared cross-surface dedup ledger so other
/// surfaces (such as routine offers) stay quiet on the same topic.
pub fn record_surface_dismissed(config_dir: &Path, text: &str, extra: Option<&str>, now_ms: u64) {
    let mut dedup = load_surface_dedup(config_dir);
    dedup.note_dismissed(
        text,
        now_ms,
        nyx_core::surface_dedup::DEFAULT_DISMISS_TTL_MS,
    );
    if let Some(other) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        dedup.note_dismissed(
            other,
            now_ms,
            nyx_core::surface_dedup::DEFAULT_DISMISS_TTL_MS,
        );
    }
    save_surface_dedup(config_dir, &dedup);
    crate::proactive::conversations::cancel_pending_for_topic(config_dir, text);
    if let Some(other) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        crate::proactive::conversations::cancel_pending_for_topic(config_dir, other);
    }
}

/// Record a Dismiss on an `askoffer:` card: suppress the topic for 30 days in
/// `ask-offers.json` and share the dismissal via `surface-dedup.json`.
pub fn dismiss_ask_offer(config_dir: &Path, card: &UpdateCard, now_ms: u64) {
    if let Some(key) = ao::cluster_key_from_source(&card.source_id) {
        let mut ledger = load_ask_ledger(config_dir);
        ao::dismiss_cluster_at(&mut ledger, key, now_ms);
        save_ask_ledger(config_dir, &ledger);
    }
    record_surface_dismissed(config_dir, &card.title, card.prompt.as_deref(), now_ms);
}

/// Record "Not interested" on an `askoffer:` card: suppress the topic for 30
/// days AND pause all routine offers for 14 days.
pub fn not_interested_ask_offer(config_dir: &Path, card: &UpdateCard, now_ms: u64) {
    let mut ledger = load_ask_ledger(config_dir);
    if let Some(key) = ao::cluster_key_from_source(&card.source_id) {
        ao::dismiss_cluster_at(&mut ledger, key, now_ms);
    }
    ao::suppress_all_until(&mut ledger, now_ms);
    save_ask_ledger(config_dir, &ledger);
    record_surface_dismissed(config_dir, &card.title, card.prompt.as_deref(), now_ms);
}

/// Clean legacy/untyped/template/chatter ledger entries and remove any live
/// `askoffer:` card that no longer passes the current bar. Returns the number
/// of cards removed.
pub fn cleanup_ask_offers(config_dir: &Path, cards: &mut Vec<UpdateCard>, now_ms: u64) -> usize {
    let mut ledger = load_ask_ledger(config_dir);
    if ao::cleanup_ledger(&mut ledger, now_ms) {
        save_ask_ledger(config_dir, &ledger);
    }
    ao::prune_invalid_offer_cards(cards, &ledger, now_ms)
}

/// Log a typed user ask locally (origin, local clock, local day). Empty text
/// is skipped so untyped turns never enter the ledger.
pub fn note_ask(config_dir: &Path, text: &str, now_ms: u64) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let sw = switches(config_dir);
    if !sw.ask_offers.enabled {
        return;
    }
    let offset = local_utc_offset(config_dir);
    let clock = nyx_core::LocalClock::at_offset(now_ms, offset);
    let day = local_day(now_ms, offset);
    let mut ledger = load_ask_ledger(config_dir);
    ao::append_ask_with_origin(
        &mut ledger,
        trimmed,
        ao::AskOrigin::Typed,
        clock.hour,
        clock.minute,
        clock.weekday,
        Some(day),
        now_ms,
    );
    save_ask_ledger(config_dir, &ledger);
}

type SurfaceTopicTexts = Vec<String>;
type SurfaceTopicWords = Vec<Vec<String>>;

fn collect_surface_topics(
    config_dir: &Path,
    all_cards: &[UpdateCard],
    now_ms: u64,
) -> (
    SurfaceTopicTexts,
    SurfaceTopicTexts,
    SurfaceTopicWords,
    SurfaceTopicWords,
) {
    let mut active = Vec::new();
    for card in all_cards {
        if card.status == UpdateStatus::Dismissed || ao::is_ask_offer_card(card) {
            continue;
        }
        if !card.title.trim().is_empty() {
            active.push(card.title.clone());
        }
        if let Some(prompt) = card.prompt.as_deref().filter(|s| !s.trim().is_empty()) {
            active.push(prompt.to_string());
        }
    }

    // Active goal follow-ups on Home / Objectives.
    let objectives = nyx_core::objectives::load(config_dir);
    if let Some(f) = nyx_core::objectives::shown_follow_up(&objectives, now_ms) {
        active.push(f.title);
        active.push(f.line);
        if !f.prompt.is_empty() {
            active.push(f.prompt);
        }
    }
    for f in nyx_core::objectives::due_follow_ups(&objectives, now_ms) {
        active.push(f.title);
        active.push(f.line);
        if !f.prompt.is_empty() {
            active.push(f.prompt);
        }
    }

    // Proactive queued outreach.
    let budget = crate::proactive::load_budget(config_dir);
    for c in budget.queue {
        if !c.topic.trim().is_empty() {
            active.push(c.topic);
        }
        if !c.action.trim().is_empty() {
            active.push(c.action);
        }
    }

    // Saved follow-up chips (when present).
    if let Ok(raw) = std::fs::read_to_string(config_dir.join("shell_follow_ups.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(map) = val.as_object() {
                for entry in map.values() {
                    if let Some(chips) = entry.get("chips").and_then(|c| c.as_array()) {
                        for chip in chips {
                            for field in ["label", "value"] {
                                if let Some(s) = chip.get(field).and_then(|v| v.as_str()) {
                                    if !s.trim().is_empty() {
                                        active.push(s.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Shared surface-dedup ledger: keep already-stemmed topic words as vectors
    // so matching never runs `topic_words` a second time (double-stem bug).
    let mut dedup = load_surface_dedup(config_dir);
    dedup.prune(now_ms);
    let active_words: Vec<Vec<String>> = dedup
        .live
        .iter()
        .filter(|e| e.surface != ASK_OFFER_SURFACE && !e.topic_words.is_empty())
        .map(|e| e.topic_words.clone())
        .collect();
    let dismissed_words: Vec<Vec<String>> = dedup
        .dismissed
        .iter()
        .filter(|e| !e.topic_words.is_empty())
        .map(|e| e.topic_words.clone())
        .collect();

    (active, Vec::new(), active_words, dismissed_words)
}

fn ask_offers(ctx: &Ctx, sw: &Switches) -> usize {
    let mut ledger = load_ask_ledger(&ctx.config_dir);
    let cleaned = ao::cleanup_ledger(&mut ledger, ctx.now);
    if cleaned {
        save_ask_ledger(&ctx.config_dir, &ledger);
    }
    let all_cards = cards(ctx);
    let has_live_offer = all_cards
        .iter()
        .any(|c| ao::is_ask_offer_card(c) && c.status != UpdateStatus::Dismissed);
    if cleaned || has_live_offer {
        let _ = crate::pulse::prune_ask_offers(&ctx.config_dir, ctx.now);
    }
    if ctx.now.saturating_sub(ledger.last_tick_ms) < ao::TICK_EVERY_MS {
        return 0;
    }
    if !sw.ask_offers.enabled {
        ledger.last_tick_ms = ctx.now;
        save_ask_ledger(&ctx.config_dir, &ledger);
        return 0;
    }
    let autos = crate::automations::load(&ctx.config_dir).unwrap_or_default();
    let existing: Vec<String> = autos
        .iter()
        .flat_map(|a| [a.name.clone(), a.instructions.clone()])
        .collect();
    let all_cards = cards(ctx);
    let live: Vec<String> = all_cards
        .iter()
        .filter(|c| c.status != UpdateStatus::Dismissed)
        .map(|c| c.source_id.clone())
        .filter(|s| !s.is_empty())
        .collect();
    let (
        active_surface_topics,
        dismissed_surface_topics,
        active_surface_topic_words,
        dismissed_surface_topic_words,
    ) = collect_surface_topics(&ctx.config_dir, &all_cards, ctx.now);
    let out = ao::tick(ao::TickInput {
        settings: &sw.ask_offers,
        ledger: &mut ledger,
        existing_autos: &existing,
        live_sources: &live,
        active_surface_topics: &active_surface_topics,
        dismissed_surface_topics: &dismissed_surface_topics,
        active_surface_topic_words: &active_surface_topic_words,
        dismissed_surface_topic_words: &dismissed_surface_topic_words,
        today: &ctx.day,
        now_ms: ctx.now,
    });
    save_ask_ledger(&ctx.config_dir, &ledger);
    let mut posted = 0;
    let mut dedup = if out.cards.is_empty() {
        None
    } else {
        Some(load_surface_dedup(&ctx.config_dir))
    };
    for card in out.cards {
        let title = card.title.clone();
        let prompt = card.prompt.clone();
        let ok = post(ctx, card);
        if ok {
            posted += 1;
            if let Some(d) = dedup.as_mut() {
                d.note_live(
                    ASK_OFFER_SURFACE,
                    prompt.as_deref().unwrap_or(&title),
                    ctx.now,
                    nyx_core::surface_dedup::DEFAULT_LIVE_TTL_MS,
                );
            }
        }
    }
    if let Some(d) = dedup {
        if posted > 0 {
            save_surface_dedup(&ctx.config_dir, &d);
        }
    }
    posted
}

// ---------------------------------------------------------------------------
// One-time helper offers: helpers that are off by default get one Pulse
// card each, with the cabin's wording. Accepting flips the helper's own
// switch (see `apply_helper_offer` in pulse.rs); dismissing is remembered
// in `app.json`, like the cabin.

pub const HELPER_SOURCE_PREFIX: &str = "helper-offer:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperOffer {
    WindDown,
    Tidy,
}

impl HelperOffer {
    pub const ALL: [HelperOffer; 2] = [HelperOffer::WindDown, HelperOffer::Tidy];

    pub fn id(self) -> &'static str {
        match self {
            HelperOffer::WindDown => "wind_down",
            HelperOffer::Tidy => "downloads_tidy",
        }
    }

    pub fn from_source(source_id: &str) -> Option<Self> {
        let id = source_id.strip_prefix(HELPER_SOURCE_PREFIX)?;
        Self::ALL.into_iter().find(|o| o.id() == id)
    }

    fn ask(self) -> &'static str {
        match self {
            HelperOffer::WindDown => "Let the PC sleep when it sits idle?",
            HelperOffer::Tidy => "Suggest Downloads cleanups?",
        }
    }

    fn hint(self) -> String {
        match self {
            HelperOffer::WindDown => {
                "Pick how long the PC sits idle before it sleeps. Never during a game, a download or a task.".into()
            }
            HelperOffer::Tidy => {
                format!(
                    "Once a week I look at Downloads and suggest old installers, big old archives and duplicates. {} moves them when you say so, and you can restore them from the Recycle Bin.",
                    nyx_core::brand::product_name()
                )
            }
        }
    }

    fn on(self, config_dir: &Path, sw: &Switches) -> bool {
        match self {
            HelperOffer::WindDown => nyx_core::wind_down::load(config_dir).on,
            HelperOffer::Tidy => sw.downloads_tidy,
        }
    }
}

fn helper_offers(ctx: &Ctx, sw: &Switches) -> usize {
    let all = cards(ctx);
    let mut posted = 0;
    for offer in HelperOffer::ALL {
        if offer.on(&ctx.config_dir, sw) || sw.helper_dismissed.iter().any(|d| d == offer.id()) {
            continue;
        }
        let source = format!("{HELPER_SOURCE_PREFIX}{}", offer.id());
        if all.iter().any(|c| c.source_id == source) {
            continue;
        }
        let mut card = feed::automate_offer_card(&source, offer.ask(), ctx.now);
        card.body = Some(offer.hint().to_string());
        card.prompt = Some(offer.ask().to_string());
        card.why = Some("A helper that is off by default.".into());
        posted += post(ctx, card) as usize;
    }
    posted
}

/// Accept on a helper offer card: flip the helper's own switch, the same
/// paths the cabin's answer uses.
pub fn apply_helper_accept(config_dir: &Path, offer: HelperOffer) -> Result<(), String> {
    match offer {
        HelperOffer::WindDown => {
            let mut tracker = nyx_core::wind_down::load(config_dir);
            tracker.on = true;
            nyx_core::wind_down::save(config_dir, &tracker)
        }
        HelperOffer::Tidy => app_json::patch(
            config_dir,
            &[("downloadsTidy", serde_json::Value::Bool(true))],
        ),
    }
}

/// Dismiss on a helper offer card: never offer that helper again.
pub fn note_helper_dismissed(config_dir: &Path, offer: HelperOffer) -> Result<(), String> {
    let mut dismissed = switches(config_dir).helper_dismissed;
    if dismissed.iter().any(|d| d == offer.id()) {
        return Ok(());
    }
    dismissed.push(offer.id().to_string());
    app_json::patch(
        config_dir,
        &[(
            "helperOffersDismissed",
            serde_json::to_value(&dismissed).map_err(|e| e.to_string())?,
        )],
    )
}

#[cfg(test)]
#[path = "pulse_digests_tests.rs"]
mod tests;
