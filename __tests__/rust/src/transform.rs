use std::path::Path;

use minify_service::{
    transform::{combine, Input},
    Config, Kind,
};

fn config() -> Config {
    Config {
        doc_root: "/site".into(),
        rewrite_css_uris: true,
        ..Config::default()
    }
}

fn source<'a>(path: &'a str, content: &'a str, skip: bool) -> Input<'a> {
    Input {
        path: Path::new(path),
        content: content.as_bytes(),
        skip,
    }
}

fn output(cfg: &Config, kind: Kind, inputs: &[Input<'_>], missing: bool, debug: bool) -> String {
    let bytes = combine(cfg, kind, inputs, missing, debug).expect("资源应当成功处理");
    String::from_utf8(bytes).expect("这些样本应保留 UTF-8")
}

#[test]
fn javascript_keeps_source_order_and_global_names() {
    let inputs = [
        source(
            "/site/first.js",
            "\u{feff}var n = 4; // 这一行不能吞掉下一个文件",
            false,
        ),
        source("/site/second.js", "(function(){ n++; })();", false),
    ];
    let result = output(&config(), Kind::Js, &inputs, false, false);
    assert!(
        result.find("var n=").unwrap() < result.find("n++").unwrap(),
        "{result}"
    );
    assert!(!result.contains('\u{feff}'));
    assert!(!result.contains("吞掉"));
}

#[test]
fn preminified_javascript_preserves_content_and_separates_adjacent_groups() {
    let inputs = [
        source("/site/a.js", "var first = 1;", false),
        source(
            "/site/b.min.js",
            "\u{feff}  var preserved  = 2;\r\nvar alsoPreserved  = 3;  ",
            true,
        ),
        source("/site/c.js", "var finalValue = first + preserved;", false),
    ];
    let result = output(&config(), Kind::Js, &inputs, false, false);
    assert!(
        result.contains("\n;var preserved  = 2;\nvar alsoPreserved  = 3;\n;"),
        "{result}"
    );
    assert!(result.ends_with("var finalValue=first+preserved;"));
}

#[test]
fn concat_only_reuses_legacy_whitespace_handling() {
    let cfg = Config {
        concat_only: true,
        ..config()
    };
    let inputs = [
        source("/site/a.js", "  var x = 1;\r\n// 第一段\r\n", false),
        source("/site/b.js", "  x += 2;\r\n ", true),
    ];
    assert_eq!(
        output(&cfg, Kind::Js, &inputs, false, true),
        "var x = 1;\n// 第一段\n\n;  x += 2;"
    );
}

#[test]
fn modern_script_without_module_transform_keeps_optional_chaining() {
    let inputs = [source(
        "/site/script.js",
        "const width = window.viewport?.width ?? 0;",
        false,
    )];
    let result = output(&config(), Kind::Js, &inputs, false, false);
    assert!(result.contains("window.viewport?.width??0"), "{result}");
}

#[test]
fn ie_conditional_javascript_comment_requests_legacy_processor() {
    let inputs = [source(
        "/site/script.js",
        "/*@cc_on var legacy = true; @*/ var sentinel = 1;",
        false,
    )];
    assert!(combine(&config(), Kind::Js, &inputs, false, false).is_err());
}

#[test]
fn css_rebases_each_source_directory() {
    let inputs = [
        source(
            "/site/assets/a/theme.css",
            r#".theme { background: url("../image one.svg?scale=2#mask"); }"#,
            false,
        ),
        source(
            "/site/assets/b/theme.css",
            ".variant { background: url(img/theme.svg); }",
            false,
        ),
    ];
    let result = output(&config(), Kind::Css, &inputs, false, false);
    assert!(
        result.contains("/assets/image one.svg?scale=2#mask")
            || result.contains(r"/assets/image\ one.svg?scale=2#mask"),
        "{result}"
    );
    assert!(result.contains("url(/assets/b/img/theme.svg)"), "{result}");
}

#[test]
fn css_rebases_uppercase_url_functions_and_keeps_text_literals() {
    let inputs = [source(
        "/site/styles/theme.css",
        r#".theme { background: URL(icon.svg); content: "url(example)"; }"#,
        false,
    )];
    let result = output(&config(), Kind::Css, &inputs, false, false);
    assert!(result.contains("url(/styles/icon.svg)"), "{result}");
    assert!(result.contains(r#"content:"url(example)""#), "{result}");
}

#[test]
fn compiled_styles_use_each_preprocessor_source_directory_for_references() {
    let inputs = [
        source(
            "/site/styles/less/theme.less",
            ".less-theme { background: url(../img/less.svg); }",
            false,
        ),
        source(
            "/site/styles/sass/theme.sass",
            ".sass-theme { background: URL(img/sass.svg); }",
            false,
        ),
        source(
            "/site/styles/scss/theme.scss",
            ".scss-theme { background: url(/img/scss.svg); }",
            false,
        ),
    ];
    let result = output(&config(), Kind::Css, &inputs, false, false);
    for expected in [
        ".less-theme{background:url(/styles/img/less.svg)}",
        ".sass-theme{background:url(/styles/sass/img/sass.svg)}",
        ".scss-theme{background:url(/img/scss.svg)}",
    ] {
        assert!(result.contains(expected), "{result}");
    }
}

#[test]
fn css_rebases_quoted_imports_with_spaces_and_preserves_reference_suffix() {
    let inputs = [source(
        "/site/static/theme.min.css",
        r#"@IMPORT "light fonts.css?q=a/../b#fragment" print;"#,
        true,
    )];
    assert_eq!(
        output(&config(), Kind::Css, &inputs, false, false),
        r#"@IMPORT "/static/light fonts.css?q=a/../b#fragment" print;"#
    );
}

#[test]
fn preminified_css_rebases_urls_and_removes_charset_only() {
    let inputs = [source(
        "/site/static/css/theme.min.css",
        r#"@charset "UTF-8"; .theme { background: url(./theme.svg); }"#,
        true,
    )];
    assert_eq!(
        output(&config(), Kind::Css, &inputs, false, false),
        ".theme { background: url(/static/css/theme.svg); }"
    );
}

#[test]
fn css_local_fragment_and_absolute_schemes_keep_their_references() {
    let content = r#".theme { clip-path:url(#clip); mask:url("//cdn.test/shape.svg#id"); background:url("data:image/svg+xml,svg(test)") }"#;
    let inputs = [source("/site/static/css/theme.min.css", content, true)];
    assert_eq!(output(&config(), Kind::Css, &inputs, false, false), content);
}

#[test]
fn css_alias_rebases_to_logical_directory() {
    let mut cfg = config();
    cfg.symlinks.insert("//theme".into(), "/colors".into());
    let inputs = [source(
        "/colors/gray/theme.min.css",
        ".theme { background: url(../icon.svg); }",
        true,
    )];
    assert_eq!(
        output(&cfg, Kind::Css, &inputs, false, false),
        ".theme { background: url(/theme/icon.svg); }"
    );
}

#[test]
fn late_import_warns_without_reordering() {
    let inputs = [
        source("/site/css/main.min.css", ".theme{color:#111}", true),
        source(
            "/site/css/other.min.css",
            r#"@import "nested/base.css" screen;"#,
            true,
        ),
    ];
    let result = output(&config(), Kind::Css, &inputs, false, false);
    assert!(result.starts_with("/* See "), "{result}");
    assert!(result.ends_with(r#".theme{color:#111}@import "/css/nested/base.css" screen;"#));
}

#[test]
fn configured_bubble_moves_import_before_rules() {
    let cfg = Config {
        bubble_css_imports: true,
        ..config()
    };
    let inputs = [
        source("/site/css/main.min.css", ".theme{color:#111}", true),
        source(
            "/site/css/other.min.css",
            r#"@import "nested/base.css" screen;"#,
            true,
        ),
    ];
    assert_eq!(
        output(&cfg, Kind::Css, &inputs, false, false),
        r#"@import "/css/nested/base.css" screen;.theme{color:#111}"#
    );
}

#[test]
fn missing_file_keeps_successful_sources_and_warning() {
    let inputs = [source("/site/valid.js", "var kept = 1;", false)];
    let result = output(&config(), Kind::Js, &inputs, true, false);
    assert!(
        result.starts_with("/* Minify: at least one missing file."),
        "{result}"
    );
    assert!(result.ends_with("\n;var kept=1;"), "{result}");
}

#[test]
fn debug_js_uses_filename_and_preserves_multiline_comments() {
    let inputs = [source(
        "/site/sub/source.js",
        "var x = 3;\r\n/* start\r\ncontinued */",
        false,
    )];
    let result = output(&config(), Kind::Js, &inputs, false, true);
    assert_eq!(
        result,
        "\n/* source.js */\n\n/* 1 */ var x = 3;\n/* 2 */ /* start\n/* 3 *| continued */\n"
    );
}

#[test]
fn old_scripts_keep_quoted_strings_and_literal_line_separators_escaped() {
    let js = r#"var s = ["hello", "line\nnext", "a\u2028b\u2029", "price: ${x}", "quote\"\\end"];"#;
    let result = output(
        &config(),
        Kind::Js,
        &[source("/site/legacy.js", js, false)],
        false,
        false,
    );
    assert!(
        !result.contains(['\x60', '\u{2028}', '\u{2029}']),
        "{result}"
    );
    let values: Vec<String> =
        serde_json::from_str(result.trim_start_matches("var s=").trim_end_matches(';')).unwrap();
    assert_eq!(
        values,
        [
            "hello",
            "line\nnext",
            "a\u{2028}b\u{2029}",
            "price: ${x}",
            "quote\"\\end"
        ]
    );
}

#[test]
fn quote_repair_does_not_touch_regular_expressions_or_native_templates() {
    let old = "var marker = /\\x60/; var text = 'value';".replace("\\x60", "\x60");
    let result = output(
        &config(),
        Kind::Js,
        &[source("/site/old.js", &old, false)],
        false,
        false,
    );
    assert!(
        result.contains("/\x60/") && result.contains("\"value\""),
        "{result}"
    );
    let modern = "var s = tag\x60answer ${value}\x60;";
    let result = output(
        &config(),
        Kind::Js,
        &[source("/site/new.js", modern, false)],
        false,
        false,
    );
    assert!(result.contains("tag\x60answer ${value}\x60"), "{result}");
}

#[test]
fn js_surrogate_escapes_still_represent_the_original_utf16_units() {
    let js = r#"var text = "\ud800\ufffd\udfff\n";"#;
    let result = output(
        &config(),
        Kind::Js,
        &[source("/site/units.js", js, false)],
        false,
        false,
    );
    assert_eq!(
        result.to_ascii_lowercase(),
        r#"var text="\ud800\ufffd\udfff\n";"#
    );
}
