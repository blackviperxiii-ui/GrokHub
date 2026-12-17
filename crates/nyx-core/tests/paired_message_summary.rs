use nyx_core::msg_channels::{paired_message_summary, ChannelKind, DmTrust, PairedMessageSummary};
use serde_json::json;

#[test]
fn paired_message_summary_filters_unpaired_senders_and_webhooks() {
    let mut trust = DmTrust::default();
    assert!(paired_message_summary(&trust, []).is_none());
    trust.pair(ChannelKind::Telegram, "paired-telegram");
    assert_eq!(
        paired_message_summary(&trust, []),
        Some(PairedMessageSummary {
            app: "Telegram",
            last_done_ms: None,
            problem: false,
        })
    );
    trust.pair(ChannelKind::Discord, "paired-discord");
    let records = [
        json!({"channel":"telegram","sender":"paired-telegram","doneMs":100}),
        json!({"channel":"discord","sender":"paired-discord","doneMs":200,
            "problem":"delivery error","text":"private message","answer":"private answer"}),
        json!({"channel":"telegram","sender":"unpaired","doneMs":300}),
        json!({"channel":"webhook","doneMs":400}),
    ];
    let summary = paired_message_summary(&trust, records.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        json!({"app":"Discord","lastDoneMs":200,"problem":true})
    );
    trust.paired.remove(&ChannelKind::Discord);
    assert_eq!(
        paired_message_summary(&trust, records),
        Some(PairedMessageSummary {
            app: "Telegram",
            last_done_ms: Some(100),
            problem: false,
        })
    );
}
