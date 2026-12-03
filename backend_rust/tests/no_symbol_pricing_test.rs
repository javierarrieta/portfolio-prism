//! The gate that keeps the price call sites switched, and the proof that it can fail.
//!
//! `scripts/check_no_symbol_pricing.sh` is the mechanism that makes "a market-data call is
//! handed the resolved symbol, not the label" true for call sites nobody has read yet. A
//! lint with no test fails by reporting success, which is indistinguishable from a clean
//! repository — so this file pins both directions: the real tree must pass, and a tree that
//! should fail must fail.
//!
//! Every failure case below runs the real script against a copy of the real `src/`, so the
//! only difference from the passing case is the file the test adds. A synthetic tree is used
//! only where the *tree* is the subject (nothing inspected, nothing resolved), because those
//! are states the real tree must never be in.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/scripts/check_no_symbol_pricing.sh"
);

/// A price call handed the label the way a copy-paste regression would do it.
const LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let _ = svc.get_price(&asset.symbol, asset.isin.as_deref(), pool).await;
}
"#;

/// The same defect with the argument list wrapped, which is what `rustfmt` does once the
/// call is long enough. A line-based pattern sees only the line holding `(`, so this case is
/// the difference between a gate and a gate that a wrapped call walks past.
const WRAPPED_LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let _ = svc
        .get_price(
            &asset.symbol,
            asset.isin.as_deref(),
            pool,
        )
        .await;
}
"#;

/// A tree with a price call and no resolution behind it: rule 1 holds vacuously, which is
/// exactly what rule 3 exists to refuse.
const UNRESOLVED_CALL: &str = r#"pub async fn price_asset(svc: &CurrencyService, pool: &PgPool) {
    let _ = svc.get_price("AAPL", None, pool).await;
}
"#;

/// A tree with no market-data call at all — the state a misspelt name list produces, and the
/// one a gate must never report as clean.
const NO_CALL: &str = r#"pub fn label(asset: &Asset) -> &str {
    &asset.symbol
}
"#;

fn run(dir: &Path) -> (i32, String) {
    let out = Command::new("bash")
        .arg(dir.join("scripts/check_no_symbol_pricing.sh"))
        .output()
        .expect("the gate script runs");
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

fn temp_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "no-symbol-pricing-{}-{label}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("scripts")).unwrap();
    fs::copy(SCRIPT, root.join("scripts/check_no_symbol_pricing.sh")).unwrap();
    root
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).expect("the source tree is readable") {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The real script next to a copy of the real `src/`.
fn tree_from_real_src(label: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = temp_root(label);
    copy_dir(&repo.join("src"), &root.join("src"));
    root
}

/// Run the gate over a copy of the real tree carrying `files` as well.
fn run_with_files(label: &str, files: &[(&str, &str)]) -> (i32, String) {
    let root = tree_from_real_src(label);
    for (path, body) in files {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, body).unwrap();
    }
    let out = run(&root);
    let _ = fs::remove_dir_all(&root);
    out
}

/// A throwaway tree holding only the script and `files`.
fn run_synthetic(label: &str, files: &[(&str, &str)]) -> (i32, String) {
    let root = temp_root(label);
    for (path, body) in files {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, body).unwrap();
    }
    let out = run(&root);
    let _ = fs::remove_dir_all(&root);
    out
}

#[test]
fn the_real_tree_passes_the_gate() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let (code, text) = run(&repo);
    assert_eq!(code, 0, "gate failed on the repository:\n{text}");
    assert!(text.contains("GATE PASSED"), "expected a pass, said:\n{text}");
    // The counts themselves are printed, so a scan that saw nothing is visible in CI output.
    assert!(
        text.contains("files mentioning a price, rate or split call:"),
        "the gate did not print what it inspected:\n{text}"
    );
    // This one is pinned rather than merely reported: it is the quantity rule 3 reads, and a
    // resolution site the scan failed to see shows up here and nowhere else. The call-site
    // total deliberately is not pinned — it moves whenever the price layer gains a test — so
    // this is the smallest number that still notices a blind scan.
    assert!(
        text.contains("call sites going through provider_symbols_for: 4"),
        "expected the four resolution sites, said:\n{text}"
    );
}

#[test]
fn a_label_handed_to_a_price_call_fails_the_gate() {
    let (code, text) = run_with_files(
        "label",
        &[("src/api_routes/label_violation.rs", LABEL_CALL)],
    );
    assert_eq!(
        code, 1,
        "a call handed the label must fail the gate:\n{text}"
    );
    assert!(
        text.contains("a call that fetches market data was handed the label"),
        "the violation was not named:\n{text}"
    );
    assert!(
        text.contains("label_violation.rs:2"),
        "the report must name the file and line:\n{text}"
    );
}

#[test]
fn a_wrapped_argument_list_is_read_as_one_call() {
    let (code, text) = run_with_files(
        "wrapped",
        &[("src/api_routes/wrapped_violation.rs", WRAPPED_LABEL_CALL)],
    );
    assert_eq!(
        code, 1,
        "a wrapped call handed the label must fail the gate:\n{text}"
    );
    assert!(
        text.contains("wrapped_violation.rs:3"),
        "a wrapped argument list was not read:\n{text}"
    );
}

#[test]
fn a_copy_of_the_real_tree_passes() {
    // The other half of the case above: its exit 1 has to come from the injected line, not
    // from something a copied tree loses. Without this, the violation test would pass on a
    // gate that fails every copy.
    let (code, text) = run_with_files("clean-copy", &[]);
    assert_eq!(code, 0, "a copy of the tree must pass:\n{text}");
}

#[test]
fn a_gate_that_inspects_nothing_fails() {
    let (code, text) = run_synthetic("nothing", &[("src/asset.rs", NO_CALL)]);
    assert_eq!(code, 1, "a vacuous scan must fail, not pass:\n{text}");
    assert!(
        text.contains("inspected nothing"),
        "the gate did not say it inspected nothing:\n{text}"
    );
}

#[test]
fn a_gated_name_that_matches_nothing_fails() {
    // The permanent form of the hand probe: misspell one name in the list and the gate must
    // say so. A name that matches no call site is that name ungated, and the other names keep
    // the file and call-site counts up, so only this check can see it.
    let script = fs::read_to_string(SCRIPT).unwrap();
    let misspelt = script.replacen("CALLS='get_price|", "CALLS='get_prrice|", 1);
    assert!(
        misspelt != script,
        "the name list moved; this test edits it by its first entry"
    );

    let root = tree_from_real_src("misspelt");
    fs::write(root.join("scripts/check_no_symbol_pricing.sh"), &misspelt).unwrap();
    let (code, text) = run(&root);
    let _ = fs::remove_dir_all(&root);

    assert_eq!(code, 1, "a misspelt call name must fail the gate:\n{text}");
    assert!(
        text.contains("no call site was inspected for: get_prrice"),
        "the gate did not name the ungated name:\n{text}"
    );
    assert!(
        !text.contains("GATE PASSED"),
        "the gate passed with one name ungated:\n{text}"
    );
}

#[test]
fn a_tree_that_resolves_nothing_fails_the_vacuous_pass_guard() {
    let (code, text) = run_synthetic("unresolved", &[("src/asset.rs", UNRESOLVED_CALL)]);
    assert_eq!(
        code, 1,
        "a tree with no resolution behind the call must fail:\n{text}"
    );
    assert!(
        text.contains("fewer than two call sites resolve through provider_symbols_for"),
        "the vacuous-pass guard did not fire:\n{text}"
    );
}
