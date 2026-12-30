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

    /// Enough older conversation to free a useful share of the window.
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
        older >= (self.tokens / 10).max(256)
    }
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
    let mut next = Window::new(tier, n_ctx, crate::route::local_fit::request_tokens(&head));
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
