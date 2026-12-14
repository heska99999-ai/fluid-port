//! Embedded single-page dark WebView2 dashboard for Fluid Port Launcher.
//!
//! All assets are compiled directly into the Rust binary via `.rs` modules and
//! `include_str!("../../assets/logo.svg")` (no Node.js / npm step and 100%
//! compliant with `xtask/src/policy.rs` file-extension rules).

mod i18n;
mod markup;
mod script;
mod styles;

const LOGO_SVG: &str = include_str!("../../assets/logo.svg");

/// Composes the complete self-contained HTML5 document served to WebView2.
pub fn render_html() -> String {
    let body = markup::BODY_HTML.replace("{{LOGO_SVG}}", LOGO_SVG);
    format!(
        r#"<!DOCTYPE html>
<html lang="it">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Fluid Port Launcher</title>
<style>
{styles}
</style>
</head>
<body>
{body}
<script>
{i18n}
{script}
</script>
</body>
</html>
"#,
        styles = styles::STYLES_CSS,
        body = body,
        i18n = i18n::I18N_JS,
        script = script::APP_JS,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_ui_has_pack25_badge_and_matching_i18n_and_field_ids() {
        let html = render_html();
        assert!(html.contains("Pack 25"));
        assert!(!html.contains("Pack 24"));
        assert!(!html.contains("Pack 23"));
        assert!(!html.contains("Pack 15"));
        assert!(!html.contains("Pack 21.1"));
        assert!(!html.contains("Pack 8–15"));
        assert!(!html.contains("Pack 12–15"));
        assert!(!html.contains("Pack 8–21.1"));
        assert!(!html.contains("Pack 12–21.1"));

        // Every new Pack 17–21.1 control ID exists in markup and script.
        for field in [
            "ray_reconstruction",
            "rr_preset",
            "anisotropy",
            "mip_bias",
            "frame_warp",
            "heap_direct",
            "object_direct",
            "submit_ahead",
            "committed_rt_placed_test",
            "short_spin",
        ] {
            let dom_id = format!("id=\"f-{field}\"");
            let js_key = format!("\"{field}\"");
            assert!(markup::BODY_HTML.contains(&dom_id), "missing {dom_id} in markup.rs");
            assert!(script::APP_JS.contains(&js_key), "missing {js_key} in script.rs");
        }

        // Every `data-i18n`, `data-i18n-placeholder`, and `data-i18n-title` key used in markup
        // exists in both IT and EN dictionaries.
        let (it_block, en_block) = i18n::I18N_JS
            .split_once("\n  en: {")
            .expect("i18n must contain both it and en blocks");
        for attr in ["data-i18n=\"", "data-i18n-placeholder=\"", "data-i18n-title=\""] {
            let mut rest = markup::BODY_HTML;
            while let Some(pos) = rest.find(attr) {
                rest = &rest[pos + attr.len()..];
                let end = rest.find('"').expect("closing quote for i18n attribute");
                let key = &rest[..end];
                let needle = format!("{key}:");
                assert!(it_block.contains(&needle), "missing IT i18n key {key} ({attr})");
                assert!(en_block.contains(&needle), "missing EN i18n key {key} ({attr})");
                rest = &rest[end + 1..];
            }
        }

        // Liquid-Glass AAA restyling invariants: Hero Stage, 4 hardware tiles, accordions,
        // </> env-tag toggle, live console filter, and zero base64 blobs.
        for required_id in [
            "id=\"btn-hero-launch\"",
            "id=\"btn-hero-precache\"",
            "id=\"hero-gpu\"",
            "id=\"hero-cpu\"",
            "id=\"hero-nv\"",
            "id=\"hero-cache\"",
            "id=\"acc-pccheck\"",
            "id=\"acc-paths\"",
            "id=\"acc-preview\"",
            "id=\"btn-toggle-env\"",
            "id=\"console-filter\"",
            "id=\"console-count\"",
            "id=\"btn-launch-stop\"",
            "id=\"btn-precache\"",
            "id=\"btn-pc-check\"",
            "id=\"btn-autodetect\"",
            "id=\"btn-copy-preview\"",
            "id=\"btn-add-env\"",
            "id=\"btn-copy-log\"",
            "id=\"btn-clear-log\"",
        ] {
            assert!(markup::BODY_HTML.contains(required_id), "missing {required_id} in markup.rs");
        }
        assert!(markup::BODY_HTML.contains("class=\"hero-banner\""));
        assert!(markup::BODY_HTML.contains("class=\"glass-accordion\""));
        assert!(styles::STYLES_CSS.contains("body.show-env-tags .env-tag"));
        assert!(script::APP_JS.contains("show-env-tags"));
        assert!(script::APP_JS.contains("console-filter"));
        assert!(!html.contains("base64,"), "UI must not embed base64 binary assets");
    }
}
