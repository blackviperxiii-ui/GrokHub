use super::*;

#[test]
fn the_models_folders_end_with_the_default_one_under_the_config_folder() {
    let cfg = std::env::temp_dir().join("grokhub-lifecycle-app-dirs");
    let d = dirs(&cfg);
    assert_eq!(d.models.last(), Some(&cfg.join("models")));
    assert_eq!(d.models.iter().filter(|p| **p == cfg.join("models")).count(), 1);
    assert!(d.of(Folder::Voice).iter().all(|p| p.ends_with("voice")));
}

#[test]
fn nothing_listed_means_nothing_runs_and_no_notice() {
    let cfg = std::env::temp_dir().join(format!("grokhub-lifecycle-app-{}", grokhub_core::new_token()));
    std::fs::create_dir_all(&cfg).unwrap();
    assert_eq!(run(&cfg, 1_000), Vec::<String>::new());
    assert_eq!(notices(&cfg, 1_000), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&cfg);
}
