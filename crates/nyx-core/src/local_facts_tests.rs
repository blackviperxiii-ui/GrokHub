use super::*;
use crate::local_setup::{self as ls, ModelKind, UseCase};

fn facts(id: &str) -> &'static Facts {
    ls::facts(id).unwrap_or_else(|| panic!("{id} has no facts"))
}

fn published(s: &Score) -> Option<(f64, &str, ReportedBy)> {
    match &s.reading {
        Reading::Published { value, source, by } => Some((*value, source, *by)),
        Reading::Unknown => None,
    }
}

#[test]
fn coding_rows_name_the_exact_repo_file_and_licence() {
    // (id, repo, file in the repo, quant, download MiB, ctx default, licence)
    const ROWS: &[(&str, &str, &str, &str, u64, u32, &str)] = &[
        (
            "qwen3-coder-next-80b-a3b-q4_k_m",
            "unsloth/Qwen3-Coder-Next-GGUF",
            "Qwen3-Coder-Next-Q4_K_M.gguf",
            "Q4_K_M",
            46_280,
            32_768,
            "Apache-2.0",
        ),
        (
            "qwen3-coder-next-80b-a3b-iq4_xs",
            "unsloth/Qwen3-Coder-Next-GGUF",
            "Qwen3-Coder-Next-IQ4_XS.gguf",
            "IQ4_XS",
            40_699,
            32_768,
            "Apache-2.0",
        ),
        (
            "qwen3-coder-next-80b-a3b-ud-iq4_xs",
            "unsloth/Qwen3-Coder-Next-GGUF",
            "Qwen3-Coder-Next-UD-IQ4_XS.gguf",
            "UD-IQ4_XS",
            36_649,
            32_768,
            "Apache-2.0",
        ),
        (
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
            "bartowski/Nemotron-Labs-Cascade-3-30B-A3B-GGUF",
            "Nemotron-Labs-Cascade-3-30B-A3B-Q4_K_M.gguf",
            "Q4_K_M",
            23_581,
            32_768,
            "OpenMDW-1.1",
        ),
        (
            "nanbeige4.3-33b-q4_k_m",
            "bartowski/Nanbeige_Nanbeige4.3-33B-GGUF",
            "Nanbeige_Nanbeige4.3-33B-Q4_K_M.gguf",
            "Q4_K_M",
            19_826,
            16_384,
            "Apache-2.0",
        ),
        (
            "nanbeige4.3-33b-iq4_xs",
            "bartowski/Nanbeige_Nanbeige4.3-33B-GGUF",
            "Nanbeige_Nanbeige4.3-33B-IQ4_XS.gguf",
            "IQ4_XS",
            17_772,
            16_384,
            "Apache-2.0",
        ),
        (
            "qwen3-coder-30b-a3b-instruct-q4_k_m",
            "unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF",
            "Qwen3-Coder-30B-A3B-Instruct-Q4_K_M.gguf",
            "Q4_K_M",
            17_697,
            32_768,
            "Apache-2.0",
        ),
        (
            "devstral-small2-24b-q4_k_m",
            "unsloth/Devstral-Small-2-24B-Instruct-2512-GGUF",
            "Devstral-Small-2-24B-Instruct-2512-Q4_K_M.gguf",
            "Q4_K_M",
            13_670,
            16_384,
            "Apache-2.0",
        ),
        (
            "qwen2.5-coder-14b-instruct-q4_k_m",
            "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF",
            "Qwen2.5-Coder-14B-Instruct-Q4_K_M.gguf",
            "Q4_K_M",
            8_572,
            16_384,
            "Apache-2.0",
        ),
        (
            "qwen2.5-coder-7b-instruct-q4_k_m",
            "bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
            "Qwen2.5-Coder-7B-Instruct-Q4_K_M.gguf",
            "Q4_K_M",
            4_466,
            8_192,
            "Apache-2.0",
        ),
        (
            "qwen3-4b-q4_k_m",
            "unsloth/Qwen3-4B-GGUF",
            "Qwen3-4B-Q4_K_M.gguf",
            "Q4_K_M",
            2_382,
            8_192,
            "Apache-2.0",
        ),
        (
            "qwen2.5-coder-3b-instruct-q4_k_m",
            "unsloth/Qwen2.5-Coder-3B-Instruct-GGUF",
            "Qwen2.5-Coder-3B-Instruct-Q4_K_M.gguf",
            "Q4_K_M",
            1_840,
            8_192,
            "Qwen Research License",
        ),
    ];
    let got: Vec<_> = ls::local_models()
        .iter()
        .filter(|m| ls::use_case(m.id) == UseCase::Coding && m.is_chat())
        .map(|m| {
            let file = m.remote_file.unwrap_or(m.file);
            (
                m.id,
                m.repo,
                file,
                m.quant,
                m.download_mb,
                m.ctx_default,
                m.license,
            )
        })
        .collect();
    assert_eq!(got, ROWS);
    assert_eq!(
        ls::model_by_id("qwen3-coder-30b-a3b-instruct-q4_k_m")
            .unwrap()
            .profile
            .ctx_max,
        Some(262_144)
    );
}

#[test]
fn licence_records_keep_both_sides_and_say_when_they_disagree() {
    for m in ls::local_models()
        .iter()
        .filter(|m| ls::use_case(m.id) == UseCase::Coding && m.is_chat())
    {
        let l = facts(m.id).license_record.as_ref().expect(m.id);
        assert_eq!(l.conflicts(), l.note.is_some(), "{}", m.id);
    }
    let pair = |id: &str| {
        let l = facts(id).license_record.as_ref().unwrap();
        (l.upstream.as_str(), l.gguf_tag.as_str(), l.conflicts())
    };
    assert_eq!(
        pair("qwen2.5-coder-3b-instruct-q4_k_m"),
        ("qwen-research", "apache-2.0", true)
    );
    assert_eq!(
        pair("devstral-small2-24b-q4_k_m"),
        ("apache-2.0", "other", true)
    );
    assert_eq!(
        pair("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"),
        ("openmdw-1.1", "openmdw-1.1", false)
    );
    let note = facts("devstral-small2-24b-q4_k_m")
        .license_record
        .as_ref()
        .unwrap()
        .note
        .as_deref();
    assert!(note
        .unwrap()
        .contains("licence file for this exact GGUF is unknown"));
}

#[test]
fn devstral_quotes_the_official_board_and_keeps_the_vendor_score_apart() {
    let f = facts("devstral-small2-24b-q4_k_m");
    let primary = f.primary_score("SWE-bench Verified").unwrap();
    assert_eq!(
        published(primary),
        Some((
            56.4,
            "https://www.swebench.com/",
            ReportedBy::OfficialLeaderboard
        ))
    );
    let vendor: Vec<f64> = f
        .scores
        .iter()
        .filter_map(published)
        .filter(|(_, _, by)| *by == ReportedBy::Vendor)
        .map(|(v, _, _)| v)
        .collect();
    assert_eq!(vendor, [68.0]);
    assert!(f
        .scores
        .iter()
        .filter_map(published)
        .all(|(v, _, _)| v != 65.8));
}

#[test]
fn no_quant_this_catalog_ships_carries_a_score_nobody_measured_on_it() {
    let mut own_quant = 0;
    for m in ls::local_models() {
        for s in &facts(m.id).scores {
            assert!(
                !s.precision.is_empty() && !s.benchmark.is_empty(),
                "{}",
                m.id
            );
            if let Some((_, source, _)) = published(s) {
                assert!(source.starts_with("https://"), "{}: {source}", m.id);
                assert_ne!(s.precision, m.quant, "{}", m.id);
            }
            if s.precision == m.quant {
                own_quant += 1;
                assert_eq!(s.reading, Reading::Unknown, "{}: {}", m.id, s.benchmark);
            }
        }
    }
    // Two benchmarks on each of the 12 coding rows and Qwen4.
    assert_eq!(own_quant, 26);
}

#[test]
fn a_published_score_needs_its_source_and_reporter() {
    #[derive(Deserialize)]
    struct Doc {
        scores: Vec<Score>,
    }
    let read = |extra: &str| {
        toml::from_str::<Doc>(&format!(
            "[[scores]]\nbenchmark = \"SWE-bench Verified\"\nprecision = \"FP8\"\n{extra}"
        ))
        .map(|d| d.scores[0].reading.clone())
    };
    assert_eq!(read("").unwrap(), Reading::Unknown);
    assert!(read("value = 68.0").is_err());
    assert!(read("value = 68.0\nsource = \"https://example.com\"").is_err());
    assert_eq!(
        read("value = 68.0\nsource = \"https://example.com\"\nreported_by = \"vendor\"").unwrap(),
        Reading::Published {
            value: 68.0,
            source: "https://example.com".into(),
            by: ReportedBy::Vendor,
        }
    );
}

#[test]
fn qwen4_is_held_off_tool_turns_until_an_engine_with_the_fix() {
    let f = facts("qwen4-35b-a3b-uncensored-q4_k_m");
    let named: Vec<&str> = f.engine_issues.iter().map(|i| i.issue.as_str()).collect();
    assert_eq!(
        named,
        ["ggml-org/llama.cpp#34529", "ggml-org/llama.cpp#36078"]
    );
    assert_eq!(f.tool_standing(Some(13_695)), ToolStanding::Held);
    assert_eq!(f.tool_standing(None), ToolStanding::Held);

    let mut fixed = f.clone();
    for i in &mut fixed.engine_issues {
        i.fixed_in = Some(14_000);
    }
    assert_eq!(fixed.tool_standing(Some(13_999)), ToolStanding::Held);
    assert_eq!(fixed.tool_standing(Some(14_000)), ToolStanding::Clear);
    assert_eq!(fixed.tool_standing(None), ToolStanding::Held);
}

#[test]
fn every_gemma_4_chat_row_is_kept_out_of_the_coding_default() {
    let standing: Vec<(&str, ToolStanding)> = ls::local_models()
        .iter()
        .filter(|m| m.kind == ModelKind::Chat && m.id.starts_with("gemma-4-"))
        .map(|m| (m.id, facts(m.id).tool_standing(Some(13_695))))
        .collect();
    assert_eq!(
        standing,
        [
            (
                "gemma-4-26b-a4b-it-abliterated-q4_k",
                ToolStanding::NotDefault
            ),
            ("gemma-4-e4b-it-abliterated-q4_k", ToolStanding::NotDefault),
            ("gemma-4-e2b-it-abliterated-q4_k", ToolStanding::NotDefault),
        ]
    );
    assert_eq!(
        facts("devstral-small2-24b-q4_k_m").tool_standing(None),
        ToolStanding::Clear
    );
}

#[test]
fn glm_5_3_flash_is_not_in_the_catalog() {
    assert!(ls::local_models()
        .iter()
        .all(|m| !m.id.contains("glm") && !m.repo.to_lowercase().contains("glm")));
}
