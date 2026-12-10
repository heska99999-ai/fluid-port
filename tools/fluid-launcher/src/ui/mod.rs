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
