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

/// A price call handed the label the way a copy-paste regression would do it. `get_price`
/// takes the asset first and the provider's symbol second, which is exactly the shape a
/// regression has to get wrong: the second argument is where the label can land.
const LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let _ = svc.get_price(asset.id, &asset.symbol, asset.isin.as_deref(), pool).await;
}
"#;

/// The same defect with the argument list wrapped, which is what `rustfmt` does once the
/// call is long enough. A line-based pattern sees only the line holding `(`, so this case is
/// the difference between a gate and a gate that a wrapped call walks past.
const WRAPPED_LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let _ = svc
        .get_price(
            asset.id,
            &asset.symbol,
            asset.isin.as_deref(),
            pool,
        )
        .await;
}
"#;

/// The regression the natural refactor produces: the label hoisted into a local, the local
/// handed to the call. Textually this is the shape the correct code already has
/// (`stats_engine.rs` hoists `fetch_as`), so the only difference between the two is whether
/// `provider_symbols` is on the right-hand side — which is the distinction the gate's second
/// spelling of the rule reads.
const HOISTED_LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let s = &asset.symbol;
    let _ = svc.get_price(asset.id, s, None, pool).await;
}
"#;

/// The same hoist with a type annotation. The annotation is a single token, and a rule that
/// required `=` immediately after the name walked past it.
const TYPED_HOISTED_LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let s: &str = &asset.symbol;
    let _ = svc.get_price(asset.id, s, None, pool).await;
}
"#;

/// The declaration and the call on one line. `rustfmt` will not leave this shape, but a hand
/// edit will, and a rule that requires the declaration to be on an *earlier* line passes it.
const SAME_LINE_HOISTED_LABEL_CALL: &str =
    r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let s = &asset.symbol; let _ = svc.get_price(asset.id, s, None, pool).await;
}
"#;

/// The same defect with the receiver named something other than `asset`. The rule is about
/// the label, not about a variable name a refactor can change, so a gate keyed on the literal
/// `asset` would pass this tree.
const RENAMED_RECEIVER_LABEL_CALL: &str =
    r#"pub async fn price_holding(holding: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let _ = svc.get_price(holding.id, &holding.symbol, None, pool).await;
}
"#;

/// The renamed receiver hoisted into a local — the second spelling of the same defect.
const RENAMED_RECEIVER_HOISTED_CALL: &str =
    r#"pub async fn price_a(a: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let sym = &a.symbol;
    let _ = svc.get_price(a.id, sym, None, pool).await;
}
"#;

/// The label bound by destructuring, which leaves no `.symbol` access for either rule to read.
const DESTRUCTURED_LABEL_CALL: &str = r#"pub async fn price_asset(asset: &Asset, svc: &CurrencyService, pool: &PgPool) {
    let Asset { symbol, .. } = asset;
    let _ = svc.get_price(asset.id, &symbol, None, pool).await;
}
"#;

/// A tree with a price call and no resolution behind it: rule 1 holds vacuously, which is
/// exactly what rule 3 exists to refuse.
const UNRESOLVED_CALL: &str = r#"pub async fn price_asset(svc: &CurrencyService, pool: &PgPool) {
    let _ = svc.get_price(0, "AAPL", None, pool).await;
}
"#;

/// A tree with no market-data call at all — the state a misspelt name list produces, and the
/// one a gate must never report as clean.
const NO_CALL: &str = r#"pub fn label(asset: &Asset) -> &str {
    &asset.symbol
}
"#;

/// The count the gate printed for one gated name, read from its `  <name>: <n>` line. Used to
/// assert each name was *seen*, without pinning a total that moves whenever the price layer
/// gains a call site.
fn count_for(text: &str, name: &str) -> usize {
    let prefix = format!("  {name}: ");
    let line = text
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("the gate reported no count for `{name}`:\n{text}"));
    line[prefix.len()..]
        .trim()
        .parse()
        .unwrap_or_else(|e| panic!("unreadable count for `{name}` ({e}):\n{text}"))
}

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
        text.contains("files mentioning a price or split-sync call:"),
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
    // Every gated name has to be seen, not just the total: a pattern that stopped matching
    // one name's call sites would leave the total healthy while that name went ungated, and
    // the floor only catches a name that matched nothing at all. The numbers are read, not
    // pinned — they move with the price layer, which is why this asserts `> 0`.
    for name in [
        "get_price",
        "get_historical_prices",
        "resolve_close",
        "sync_splits_for_asset",
    ] {
        assert!(
            count_for(&text, name) > 0,
            "the scan saw no call site for `{name}`:\n{text}"
        );
    }
    // The hoist rule's inspection is reported too, so a run that collected nothing is visible
    // rather than silent. One local holds the label in this tree (`stats_engine.rs`'s
    // display/key local, which is never handed to a gated call); the number is not pinned for
    // the same reason as the counts above.
    assert!(
        text.contains("locals holding the label with no resolution on the right-hand side: "),
        "the gate did not report the locals it collected:\n{text}"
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
fn a_label_hoisted_into_a_local_fails_the_gate() {
    let (code, text) = run_with_files(
        "hoisted",
        &[(
            "src/api_routes/hoisted_violation.rs",
            HOISTED_LABEL_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a call handed a local that holds the label must fail the gate:\n{text}"
    );
    assert!(
        text.contains("hoisted_violation.rs:3"),
        "the call handed the hoisted local was not named:\n{text}"
    );
    assert!(
        text.contains("handed `s`, which holds the label"),
        "the report did not say the argument was a local holding the label:\n{text}"
    );
}

#[test]
fn a_type_annotated_hoist_is_still_the_label() {
    let (code, text) = run_with_files(
        "typed-hoist",
        &[(
            "src/api_routes/typed_hoist_violation.rs",
            TYPED_HOISTED_LABEL_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a typed hoist of the label must fail the gate:\n{text}"
    );
    assert!(
        text.contains("typed_hoist_violation.rs:3"),
        "the call handed the typed hoist was not named:\n{text}"
    );
    assert!(
        text.contains("handed `s`, which holds the label"),
        "the report did not say the argument was a local holding the label:\n{text}"
    );
}

#[test]
fn a_hoist_on_the_same_line_as_the_call_is_still_the_label() {
    let (code, text) = run_with_files(
        "same-line-hoist",
        &[(
            "src/api_routes/same_line_hoist_violation.rs",
            SAME_LINE_HOISTED_LABEL_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a hoist on the call's own line must fail the gate:\n{text}"
    );
    assert!(
        text.contains("same_line_hoist_violation.rs:2"),
        "the same-line hoist was not reported:\n{text}"
    );
    assert!(
        text.contains("handed `s`, which holds the label"),
        "the report did not say the argument was a local holding the label:\n{text}"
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

#[test]
fn a_label_behind_a_renamed_receiver_fails_the_gate() {
    // The rule is "a price call is not handed the label", not "a call is not handed a field
    // of a binding named `asset`". A refactor that renames the binding must not take the call
    // out of the gate's sight.
    let (code, text) = run_with_files(
        "renamed-receiver",
        &[(
            "src/api_routes/renamed_receiver_violation.rs",
            RENAMED_RECEIVER_LABEL_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a call handed another binding's symbol must fail the gate:\n{text}"
    );
    assert!(
        text.contains("renamed_receiver_violation.rs:2"),
        "the report must name the call:\n{text}"
    );
}

#[test]
fn a_hoist_from_a_renamed_receiver_fails_the_gate() {
    let (code, text) = run_with_files(
        "renamed-hoist",
        &[(
            "src/api_routes/renamed_hoist_violation.rs",
            RENAMED_RECEIVER_HOISTED_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a local holding another binding's symbol must fail the gate:\n{text}"
    );
    assert!(
        text.contains("handed `sym`, which holds the label"),
        "the report did not say the argument was a local holding the label:\n{text}"
    );
}

#[test]
fn a_destructured_label_fails_the_gate() {
    // `let Asset { symbol, .. } = asset;` binds the label to a bare name: no `.symbol`
    // access appears at the call site, so only the destructuring rule can see it.
    let (code, text) = run_with_files(
        "destructured",
        &[(
            "src/api_routes/destructured_violation.rs",
            DESTRUCTURED_LABEL_CALL,
        )],
    );
    assert_eq!(
        code, 1,
        "a destructured label must fail the gate:\n{text}"
    );
    assert!(
        text.contains("handed `symbol`, which holds the label"),
        "the report did not say the argument was the destructured label:\n{text}"
    );
}
