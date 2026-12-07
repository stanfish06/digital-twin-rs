//! Prints a Markdown table of every G1 report in the results directory.

use g1_common::{Report, results_dir};

fn main() {
    let dir = std::env::args().nth(1).map(Into::into).unwrap_or_else(results_dir);
    let mut reports: Vec<Report> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
        .collect();
    reports.sort_by(|a, b| (a.parts, &a.bench).cmp(&(b.parts, &b.bench)));
    println!("| bench | parts | adapter | size | view | frame p50 ms | frame p95 ms | gpu total p50 ms |");
    println!("|---|---|---|---|---|---|---|---|");
    for r in &reports {
        for v in &r.views {
            let gpu = v
                .gpu_ms
                .get("total")
                .map(|s| format!("{:.2}", s.p50))
                .unwrap_or_else(|| "-".into());
            println!(
                "| {} | {} | {} | {}x{} | {} | {:.2} | {:.2} | {} |",
                r.bench, r.parts, r.adapter, r.width, r.height, v.name, v.frame_ms.p50, v.frame_ms.p95, gpu
            );
        }
    }
}
