//! Frozen synthetic replay. This reports both lost content and retained chrome.
use fndr_lib::capture::text_cleanup::build_high_signal_text_for_app;
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    id: String,
    split: String,
    app: String,
    input: String,
    keep: Vec<String>,
    drop: Vec<String>,
}

#[test]
fn reports_content_retention_noise_and_order_by_split() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("fixtures/capture_text_replay.json")).unwrap();
    for split in ["development", "holdout"] {
        let selected = cases
            .iter()
            .filter(|case| case.split == split)
            .collect::<Vec<_>>();
        assert!(!selected.is_empty());
        let (mut kept, mut keep_total, mut dropped, mut drop_total, mut ordered) = (0, 0, 0, 0, 0);
        let (mut input_bytes, mut output_bytes) = (0, 0);
        let (mut critical_kept, mut critical_total) = (0, 0);
        for case in &selected {
            let output = build_high_signal_text_for_app(&case.app, &case.input).text;
            input_bytes += case.input.len();
            output_bytes += output.len();
            let lines = output.lines().collect::<Vec<_>>();
            let positions = case
                .keep
                .iter()
                .filter_map(|line| lines.iter().position(|out| *out == line))
                .collect::<Vec<_>>();
            for line in &case.keep {
                let lower = line.to_ascii_lowercase();
                if line.chars().any(|ch| ch.is_ascii_digit())
                    || [" not ", " no ", " blocked ", " pending ", " | "]
                        .iter()
                        .any(|cue| format!(" {lower} ").contains(cue))
                {
                    critical_total += 1;
                    critical_kept += usize::from(lines.contains(&line.as_str()));
                }
            }
            kept += positions.len();
            keep_total += case.keep.len();
            dropped += case
                .drop
                .iter()
                .filter(|line| !lines.contains(&line.as_str()))
                .count();
            drop_total += case.drop.len();
            ordered += usize::from(
                positions.len() == case.keep.len()
                    && positions.windows(2).all(|pair| pair[0] < pair[1]),
            );
            for line in case.keep.iter().chain(&case.drop) {
                assert!(
                    case.input.lines().any(|original| original == line),
                    "{} has a label absent from input",
                    case.id
                );
            }
        }
        println!("{split}: content retained {kept}/{keep_total}; chrome removed {dropped}/{drop_total}; complete ordered cases {ordered}/{}; critical lines {critical_kept}/{critical_total}; bytes {input_bytes} input / {output_bytes} output", selected.len());
    }
}

#[derive(Deserialize)]
struct SourceCase {
    id: String,
    split: String,
    ax: String,
    ocr: String,
    required: String,
    forbidden: String,
}

#[test]
fn reports_current_length_only_source_choice_on_synthetic_pairs() {
    let cases: Vec<SourceCase> =
        serde_json::from_str(include_str!("fixtures/capture_source_replay.json")).unwrap();
    for split in ["development", "holdout"] {
        let selected = cases
            .iter()
            .filter(|case| case.split == split)
            .collect::<Vec<_>>();
        let mut retained = 0;
        let mut conflicts = 0;
        for case in &selected {
            assert!(
                case.ax.contains(&case.required) || case.ocr.contains(&case.required),
                "{} has no labeled fact",
                case.id
            );
            // Mirrors VS-16's 200-character threshold with browser semantic text absent.
            let chosen = if case.ax.chars().count() >= 200 {
                &case.ax
            } else {
                &case.ocr
            };
            retained += usize::from(chosen.contains(&case.required));
            conflicts += usize::from(chosen.contains(&case.forbidden));
        }
        println!("{split}: labeled fact retained {retained}/{}; conflicting text selected {conflicts}/{}", selected.len(), selected.len());
    }
}
