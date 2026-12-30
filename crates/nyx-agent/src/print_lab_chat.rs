//! Print Lab's own chat, the drawer on its page. The chat is marked by its id,
//! like a scratch chat, so it stays Print Lab's after a restart and when it is
//! opened in Chat. The mark pins the print3d, blender and cad tools
//! ([`crate::tools::registry::pinned_tools`]); it allows nothing by itself.

use std::path::Path;

/// The start of the chat's id (`PRINT_LAB_CHAT_PREFIX` in
/// `ui/src/features/print-lab/chatStore.ts`). It is a shell chat id too.
pub(crate) const PREFIX: &str = "shell-printlab-";

/// Whether `conversation_id` is Print Lab's chat or one of its helpers.
pub(crate) fn is_print_lab(conversation_id: &str) -> bool {
    conversation_id.trim_start().starts_with(PREFIX)
}

/// Wrap Print Lab context JSON in the agent's untrusted-data fence.
pub fn fence_context(json: &str) -> String {
    crate::harness::provenance::note_print_lab(json);
    crate::tools::fence::fence("print_lab", json)
}

/// Where a model named in the chat is: the page knows it only by file name.
pub(crate) fn turn_note(conversation_id: &str) -> Option<String> {
    is_print_lab(conversation_id).then(|| note(&crate::perm::app_config_dir()))
}

fn note(config_dir: &Path) -> String {
    format!(
        "This chat is on the Print Lab page. A model named here is a file in {}.",
        config_dir.join("print-lab").display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_print_lab_id_marks_the_chat() {
        assert!(is_print_lab("shell-printlab-m3x9-ab12cd"));
        assert!(is_print_lab("shell-printlab-m3x9-ab12cd/2"));
        assert!(!is_print_lab("shell-m3x9-ab12cd"));
        assert!(!is_print_lab("shell-scratch-printlab-"));
        assert!(!is_print_lab(""));
        assert_eq!(turn_note("shell-m3x9-ab12cd"), None);
    }

    #[test]
    fn the_note_names_the_models_folder() {
        let dir = Path::new("config");
        let folder = dir.join("print-lab");
        assert_eq!(
            note(dir),
            format!(
                "This chat is on the Print Lab page. A model named here is a file in {}.",
                folder.display()
            )
        );
    }
}
