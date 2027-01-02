//! The part of a sent message the Brief sorts: what the person asked, without
//! the context and attachment lines the app put after it.

use nyx_core::at_context::{ATTACHED_CONTEXT_HEADER, without_print_lab};
use nyx_core::attach::{AttachKind, split_attached};

/// `text` cut before its attached context, with each attachment line reduced
/// to the file's name. The name stays so "fix this" with `main.rs` attached
/// still reads as code.
pub(crate) fn own_ask(text: &str) -> String {
    let header = format!("\n\n{ATTACHED_CONTEXT_HEADER}\n");
    let body = match text.split_once(header.as_str()) {
        Some((before, _)) => before.to_string(),
        None => without_print_lab(text),
    };
    let (typed, chips) = split_attached(&body, |line| {
        line == "[image]" || line == crate::image_budget::OLD_IMAGE_PLACEHOLDER
    });
    if chips.is_empty() {
        return body;
    }
    let mut lines: Vec<&str> = Vec::new();
    if !typed.trim().is_empty() {
        lines.push(typed);
    }
    lines.extend(chips.iter().map(|chip| chip_name(chip)));
    lines.join("\n")
}

/// The file name in a chip label such as "Document report.pdf".
fn chip_name(chip: &str) -> &str {
    [
        AttachKind::Image,
        AttachKind::Video,
        AttachKind::Doc,
        AttachKind::Model,
        AttachKind::Other,
    ]
    .into_iter()
    .find_map(|kind| chip.strip_prefix(nyx_core::attach_chip_label(kind, "").as_str()))
    .unwrap_or(chip)
}

/// True for a user-role line the app wrote for the model: a nudge, a
/// background notice or a compaction summary.
pub(crate) fn is_app_written(text: &str) -> bool {
    nyx_core::harness_view::is_harness_steering_text(text)
        || nyx_core::harness_view::is_compaction_artifact_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::attach_send_line;

    #[test]
    fn attachments_shrink_to_their_names_and_context_is_cut() {
        let doc = attach_send_line(AttachKind::Doc, "q3 report.pdf", "/home/user/q3 report.pdf");
        let model = attach_send_line(AttachKind::Model, "cube.stl", "/home/user/cube.stl");
        let sent = format!("Summarize this\n{doc}\n{model} It is 2048 bytes.");
        assert_eq!(own_ask(&sent), "Summarize this\nq3 report.pdf\ncube.stl");
        assert_eq!(own_ask(&doc), "q3 report.pdf");
        let with_context =
            format!("what is @file:a.rs\n{doc}\n\n{ATTACHED_CONTEXT_HEADER}\n### file:a.rs\nerror");
        assert_eq!(own_ask(&with_context), "what is @file:a.rs\nq3 report.pdf");
        assert_eq!(own_ask("  plain words\n"), "  plain words\n");
    }
}
