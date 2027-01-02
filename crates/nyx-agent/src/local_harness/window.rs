//! When an on-device chat compacts its older turns: before it reaches the
//! part of the tier's KV window the device needs for its answer.

use super::Tier;
use crate::client::{InputItem, ResponsesRequest};
use crate::compact::estimate_input_tokens;

/// The window a chat's last on-device step ran in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) tier: Tier,
    pub(crate) tokens: u64,
    /// Tokens the fitted system prompt and tools took.
    pub(crate) fixed: u64,
    /// No new compaction until the prompt grows past this.
    pub(crate) floor: u64,
}

impl Window {
    pub(crate) fn new(tier: Tier, n_ctx: u64, fixed: u64) -> Self {
        Self {
            tier,
            tokens: n_ctx.min(tier.kv_ceiling()).max(1),
            fixed,
            floor: 0,
        }
    }

    /// [`Self::new`] for a launch whose context measured prefill grew to
    /// `grown`: the chat may use that much past the tier's ceiling.
    pub(crate) fn granted(tier: Tier, n_ctx: u64, fixed: u64, grown: u64) -> Self {
        let mut w = Self::new(tier, n_ctx, fixed);
        w.tokens = w.tokens.max(n_ctx.min(grown));
        w
    }

    pub(crate) fn limit(&self) -> u64 {
        let at = self.tokens * u64::from(self.tier.compact_at_pct()) / 100;
        // Past this the window fit starts dropping older turns.
        let fit = self
            .tokens
            .saturating_sub(crate::route::local_fit::reply_reserve(self.tokens));
        at.min(fit).max(1)
    }

    /// Verbatim tail kept after a compaction.
    pub(crate) fn tail_budget(&self) -> u64 {
        (self.tokens / 8).clamp(256, crate::compact::RECENT_TAIL_TOKEN_BUDGET)
    }

    /// Most words the summary may take.
    pub(crate) fn summary_words(&self) -> u32 {
        (self.tokens / 64).clamp(60, 400) as u32
    }

    pub(crate) fn used(&self, history: &[InputItem]) -> u64 {
        self.fixed + estimate_input_tokens(conversation(history))
    }

    /// The chat should compact before its next step.
    pub(crate) fn due(&self, history: &[InputItem]) -> bool {
        let used = self.used(history);
        used >= self.limit() && used > self.floor && self.has_older(history)
    }

    /// Enough older conversation, or enough of this turn's older tool
    /// outputs, to free a useful share of the window.
    fn has_older(&self, history: &[InputItem]) -> bool {
        let rest = conversation(history);
        let Some(ask) = rest.iter().rposition(is_ask) else {
            return false;
        };
        let older: u64 = rest[..ask]
            .iter()
            .filter(|i| !crate::compact::is_compaction_message(i))
            .map(|i| estimate_input_tokens(std::slice::from_ref(i)))
            .sum();
        older >= self.useful() || self.fold_due(history)
    }

    /// The least a compaction or a fold has to free to be worth a cache break.
    fn useful(&self) -> u64 {
        (self.tokens / 10).max(256)
    }

    /// One turn has run long enough on tools that folding its older outputs
    /// frees a useful share of the window: a coding turn of many reads and
    /// test runs has no older turn to compact.
    pub(crate) fn fold_due(&self, history: &[InputItem]) -> bool {
        let at = foldable(history);
        let tokens: u64 = at
            .iter()
            .map(|i| estimate_input_tokens(std::slice::from_ref(&history[*i])))
            .sum();
        !at.is_empty() && tokens >= self.useful()
    }
}

/// A turn folds its older tool outputs once it holds this many.
pub(crate) const FOLD_MIN_OUTPUTS: usize = 6;
/// The newest tool outputs of a turn stay whole through a fold.
pub(crate) const FOLD_KEEP_OUTPUTS: usize = 3;
/// A shorter output is left alone: its fold line would save nothing.
pub(crate) const FOLD_MIN_BYTES: usize = 480;
/// How the line a fold leaves in place of an output's body opens.
pub(crate) const FOLDED_OPEN: &str = "[Folded: ";

/// A fold already took this output's body.
pub(crate) fn is_folded(output: &str) -> bool {
    output.lines().take(8).any(|l| l.starts_with(FOLDED_OPEN))
}

/// Where in `history` the newest turn's tool outputs sit that a fold would
/// collapse: every output after the newest ask except the newest
/// [`FOLD_KEEP_OUTPUTS`], the newest `todo_write` result (the checklist the
/// turn is working through) and any that is already short. Empty until the
/// turn holds [`FOLD_MIN_OUTPUTS`] outputs.
pub(crate) fn foldable(history: &[InputItem]) -> Vec<usize> {
    let from = lead(history);
    let Some(ask) = history[from..].iter().rposition(is_ask) else {
        return Vec::new();
    };
    let turn = from + ask + 1;
    let outputs: Vec<usize> = (turn..history.len())
        .filter(|i| matches!(history[*i], InputItem::FunctionCallOutput { .. }))
        .collect();
    if outputs.len() < FOLD_MIN_OUTPUTS {
        return Vec::new();
    }
    let checklist = history[turn..].iter().rev().find_map(|item| match item {
        InputItem::FunctionCall { call_id, name, .. } if name == "todo_write" => {
            Some(call_id.as_str())
        }
        _ => None,
    });
    outputs[..outputs.len() - FOLD_KEEP_OUTPUTS]
        .iter()
        .copied()
        .filter(|i| match &history[*i] {
            InputItem::FunctionCallOutput { call_id, output } => {
                output.len() >= FOLD_MIN_BYTES
                    && Some(call_id.as_str()) != checklist
                    && !is_folded(output)
                    && !crate::compact::already_shrunk(output)
            }
            _ => false,
        })
        .collect()
}

pub(crate) fn is_ask(item: &InputItem) -> bool {
    matches!(item, InputItem::Message { role, .. } if role == "user")
        && !crate::compact::is_app_note(item)
        && !crate::compact::is_compaction_message(item)
}

fn lead(items: &[InputItem]) -> usize {
    items
        .iter()
        .take_while(|i| matches!(i, InputItem::Message { role, .. } if role == "system"))
        .count()
}

fn conversation(items: &[InputItem]) -> &[InputItem] {
    &items[lead(items)..]
}

/// Remember the window `fitted` went to the device in.
pub(crate) fn note(id: &str, tier: Tier, n_ctx: u64, fitted: &ResponsesRequest) {
    if id.is_empty() || n_ctx == 0 {
        return;
    }
    let head = ResponsesRequest {
        input: fitted.input[..lead(&fitted.input)].to_vec(),
        tools: fitted.tools.clone(),
        model: String::new(),
        effort: None,
        conversation_id: String::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    let mut next = Window::granted(
        tier,
        n_ctx,
        crate::route::local_fit::request_tokens(&head),
        crate::route::local_autoconfig::grown_ctx_now(),
    );
    super::with_session(id, |s| {
        if let Some(prev) = s.window.filter(|p| p.tokens == next.tokens) {
            next.floor = prev.floor;
        }
        s.window = Some(next);
    });
}

/// This chat's window when its next step stays on device and compaction is due.
pub(crate) fn due(id: &str, context_length: u64, history: &[InputItem]) -> Option<Window> {
    current(id, context_length).filter(|w| w.due(history))
}

/// The window this chat runs on device in, while auto-compaction is on.
pub(crate) fn current(id: &str, context_length: u64) -> Option<Window> {
    if context_length == 0 || !crate::route::local_live::runs_here(id) {
        return None;
    }
    super::session(id)?.window
}

/// After a compaction, wait for real growth before the next one.
pub(crate) fn settled(id: &str, history: &[InputItem]) {
    super::with_session(id, |s| {
        if let Some(w) = s.window.as_mut() {
            let used = w.used(history);
            w.floor = if used >= w.limit() {
                used + w.tokens / 10
            } else {
                0
            };
        }
    });
}

thread_local! {
    static COMPACTING: std::cell::Cell<Option<Window>> = const { std::cell::Cell::new(None) };
}

/// While held, this thread's compaction runs on device for `window`.
pub(crate) struct OnDevice(Option<Window>);

impl OnDevice {
    pub(crate) fn set(window: Window) -> Self {
        Self(COMPACTING.with(|c| c.replace(Some(window))))
    }
}

impl Drop for OnDevice {
    fn drop(&mut self) {
        COMPACTING.with(|c| c.set(self.0));
    }
}

pub(crate) fn compacting() -> Option<Window> {
    COMPACTING.with(std::cell::Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ContentPart;

    fn msg(role: &str, text: &str) -> InputItem {
        InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    /// One coding turn: the ask, then `sizes.len()` tool calls whose results
    /// are that many bytes each, a file read and a command by turns.
    fn turn(sizes: &[usize]) -> Vec<InputItem> {
        let mut h = vec![msg("system", "Be brief."), msg("user", "fix the parser")];
        for (k, bytes) in sizes.iter().enumerate() {
            let (name, arguments) = if k % 2 == 0 {
                ("read_file", format!(r#"{{"target_file":"src/a{k}.rs"}}"#))
            } else {
                (
                    "run_terminal_command",
                    r#"{"command":"cargo test"}"#.to_string(),
                )
            };
            h.push(InputItem::FunctionCall {
                call_id: format!("c{k}"),
                name: name.into(),
                arguments,
            });
            h.push(InputItem::FunctionCallOutput {
                call_id: format!("c{k}"),
                output: "x".repeat(*bytes),
            });
        }
        h
    }

    #[test]
    fn a_grown_context_is_used_past_the_tier_ceiling() {
        assert_eq!(Window::granted(Tier::T0, 32_768, 500, 0).tokens, 8_192);
        let w = Window::granted(Tier::T0, 32_768, 500, 32_768);
        assert_eq!((w.tokens, w.limit()), (32_768, 22_937));
        assert_eq!(
            Window::granted(Tier::T1, 65_536, 500, 16_384).tokens,
            32_768
        );
        assert_eq!(
            Window::granted(Tier::T0, 16_384, 500, 32_768).tokens,
            16_384
        );
    }

    #[test]
    fn one_long_turn_comes_due_on_its_own_tool_outputs() {
        let w = Window::new(Tier::T0, 8_192, 500);
        assert_eq!(w.limit(), 5_734);
        // 1 ask and 12 results of about 600 tokens each: nothing is older
        // than the ask, and the turn alone is past the line.
        let h = turn(&[2_400; 12]);
        // 29_351 bytes of conversation at 4 a token, plus the fixed 500.
        assert_eq!(w.used(&h), 7_837);
        assert!(w.fold_due(&h));
        assert!(w.due(&h));
        // Every result but the newest three, by its place in the history.
        assert_eq!(foldable(&h), vec![3, 5, 7, 9, 11, 13, 15, 17, 19]);
    }

    #[test]
    fn a_turn_with_nothing_worth_folding_is_not_due() {
        let w = Window::new(Tier::T0, 8_192, 500);
        // Five results past the line: fewer than a fold starts at.
        let few = turn(&[5_000; 5]);
        assert!(w.used(&few) >= w.limit());
        assert_eq!(foldable(&few), Vec::<usize>::new());
        assert!(!w.due(&few));
        // Nine short results under three long ones: the long ones are the
        // newest three, which stay, and the short ones would save nothing.
        let mut sizes = vec![100; 9];
        sizes.extend([8_000; 3]);
        let newest_heavy = turn(&sizes);
        assert!(w.used(&newest_heavy) >= w.limit());
        assert_eq!(foldable(&newest_heavy), Vec::<usize>::new());
        assert!(!w.due(&newest_heavy));
        // Older results that could fold but free under a tenth of the
        // window (819 tokens): three of 1_000 bytes are about 750.
        let mut sizes = vec![1_000; 3];
        sizes.extend([8_000; 3]);
        let light = turn(&sizes);
        assert_eq!(foldable(&light), vec![3, 5, 7]);
        assert!(!w.fold_due(&light));
        assert!(!w.due(&light));
    }

    #[test]
    fn the_newest_checklist_and_folded_results_are_left_alone() {
        let mut h = turn(&[2_400; 12]);
        // The turn's checklist, written at its second call.
        h[4] = InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "todo_write".into(),
            arguments: r#"{"todos":[]}"#.into(),
        };
        // A result an earlier fold already took.
        h[7] = InputItem::FunctionCallOutput {
            call_id: "c2".into(),
            output: format!("{FOLDED_OPEN}read_file gave 60 lines]\n{}", "y".repeat(600)),
        };
        assert_eq!(foldable(&h), vec![3, 9, 11, 13, 15, 17, 19]);
    }
}
