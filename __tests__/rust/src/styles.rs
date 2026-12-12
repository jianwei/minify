use minify_service::resolver::{self, Selection};
use minify_service::styles::{StyleError, Styles};
use minify_service::Config;
use std::fs::{self, FileTimes, OpenOptions};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

const MEMORY_LIMIT: u64 = 1024 * 1024;

fn fixture() -> (TempDir, Config) {
    let temp = tempfile::tempdir().unwrap();
    let doc = temp.path().join("public");
    fs::create_dir_all(doc.join("style")).unwrap();
    (
        temp,
        Config {
            doc_root: doc,
            ..Config::default()
        },
    )
}

fn write(cfg: &Config, filename: &str, content: &str) {
    fs::write(cfg.doc_root.join("style").join(filename), content).unwrap();
}

fn generated(styles: &Styles, cfg: &Config, file: &str) -> Result<Selection, StyleError> {
    let mut selection = resolver::resolve(cfg, &format!("b=style&f={file}")).unwrap();
    styles.compile(cfg, &mut selection)?;
    Ok(selection)
}

fn css(selection: &Selection) -> &str {
    std::str::from_utf8(selection.sources[0].compiled.as_ref().unwrap()).unwrap()
}

fn timestamp(path: &Path, seconds: u64, nanos: u32) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(seconds, nanos)))
        .unwrap();
}

#[test]
fn compiles_indented_sass_scss_and_less_in_rust() {
    let (_temp, cfg) = fixture();
    write(
        &cfg,
        "main.sass",
        "$base: red\n.card\n  color: $base\n  .badge\n    color: blue\n",
    );
    write(
        &cfg,
        "main.scss",
        "$base: red; .card { color: $base; .badge { color: blue; } }",
    );
    write(
        &cfg,
        "main.less",
        "@base: red; .card { color: @base; .badge { color: blue; } }",
    );
    let styles = Styles::new(MEMORY_LIMIT);
    for name in ["main.sass", "main.scss", "main.less"] {
        let result = generated(&styles, &cfg, name).unwrap();
        let body = css(&result);
        assert!(body.contains("color: red"), "{name} {body}");
        assert!(body.contains(".card .badge"), "{name} {body}");
        assert!(body.contains("color: blue"), "{name} {body}");
    }
}

#[test]
fn less_nested_import_is_recompiled_after_import_content_changes_at_same_mtime() {
    let (_temp, cfg) = fixture();
    write(
        &cfg,
        "main.less",
        "@import \"layer.less\"; .card { width: @width; }",
    );
    write(&cfg, "layer.less", "@import \"vars.less\";");
    write(&cfg, "vars.less", "@width: 5px;");
    let changed = cfg.doc_root.join("style/vars.less");
    let entry = cfg.doc_root.join("style/main.less");
    let middle = cfg.doc_root.join("style/layer.less");
    timestamp(&entry, 1_700_000_001, 0);
    timestamp(&middle, 1_700_000_002, 0);
    timestamp(&changed, 1_700_000_003, 1);
    let styles = Styles::new(MEMORY_LIMIT);
    let first = generated(&styles, &cfg, "main.less").unwrap();
    assert!(css(&first).contains("width: 5px"));
    assert_eq!(first.mtime, 1_700_000_003);
    write(&cfg, "new-vars.less", "@width: 9px;");
    let replacement = cfg.doc_root.join("style/new-vars.less");
    timestamp(&replacement, 1_700_000_003, 1);
    fs::rename(replacement, changed).unwrap();
    let second = generated(&styles, &cfg, "main.less").unwrap();
    assert!(css(&second).contains("width: 9px"));
}

#[test]
fn sass_use_finds_partials_and_includes_their_mtime() {
    let (_temp, cfg) = fixture();
    write(
        &cfg,
        "index.scss",
        "@use \"settings\"; .card { color: settings.$color; }",
    );
    write(&cfg, "_settings.scss", "$color: blue;");
    timestamp(&cfg.doc_root.join("style/index.scss"), 1_700_000_001, 0);
    timestamp(&cfg.doc_root.join("style/_settings.scss"), 1_700_000_002, 0);
    let styles = Styles::new(MEMORY_LIMIT);
    let result = generated(&styles, &cfg, "index.scss").unwrap();
    assert_eq!(result.mtime, 1_700_000_002);
    assert!(css(&result).contains("color: blue"));
}

#[test]
fn sass_forward_reads_an_indented_partial_through_an_index_module() {
    let (_temp, cfg) = fixture();
    let directory = cfg.doc_root.join("style/settings");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("_index.scss"), "@forward \"values\";").unwrap();
    fs::write(directory.join("_values.sass"), "$color: green\n").unwrap();
    write(
        &cfg,
        "index.scss",
        "@use \"settings\"; .card { color: settings.$color; }",
    );
    let styles = Styles::new(MEMORY_LIMIT);
    let result = generated(&styles, &cfg, "index.scss").unwrap();
    assert!(css(&result).contains("color: green"));
}

#[test]
fn optional_less_import_added_later_invalidates_the_result() {
    let (_temp, cfg) = fixture();
    write(
        &cfg,
        "main.less",
        "@import (optional) \"custom.less\"; .card { color: red; }",
    );
    let styles = Styles::new(MEMORY_LIMIT);
    let first = generated(&styles, &cfg, "main.less").unwrap();
    assert!(!css(&first).contains(".custom"));
    write(&cfg, "custom.less", ".custom { color: blue; }");
    let second = generated(&styles, &cfg, "main.less").unwrap();
    assert!(css(&second).contains(".custom"));
}

#[test]
fn rejects_sources_imported_outside_configured_style_directories() {
    let (_temp, mut cfg) = fixture();
    cfg.allow_dirs.push("//style".into());
    fs::write(cfg.doc_root.join("shared.scss"), "$color: green;").unwrap();
    write(
        &cfg,
        "main.scss",
        "@import \"../shared.scss\"; .card { color: $color; }",
    );
    let styles = Styles::new(MEMORY_LIMIT);
    assert!(matches!(
        generated(&styles, &cfg, "main.scss"),
        Err(StyleError::Denied)
    ));
}

#[cfg(unix)]
#[test]
fn rejects_a_dependency_symlink_that_changes_to_an_unapproved_target() {
    use std::os::unix::fs::symlink;
    let (temp, cfg) = fixture();
    let outside = temp.path().join("shared.less");
    fs::write(&outside, "@color: green;").unwrap();
    write(&cfg, "inside.less", "@color: red;");
    write(
        &cfg,
        "main.less",
        "@import \"vars.less\"; .card { color: @color; }",
    );
    let alias = cfg.doc_root.join("style/vars.less");
    symlink("inside.less", &alias).unwrap();
    let styles = Styles::new(MEMORY_LIMIT);
    assert!(css(&generated(&styles, &cfg, "main.less").unwrap()).contains("color: red"));
    fs::remove_file(&alias).unwrap();
    symlink(outside, &alias).unwrap();
    assert!(matches!(
        generated(&styles, &cfg, "main.less"),
        Err(StyleError::Denied)
    ));
}

#[test]
fn denies_dynamic_imports_and_less_file_reading_functions() {
    let (_temp, cfg) = fixture();
    let styles = Styles::new(MEMORY_LIMIT);
    for text in [
        "@name: 'variables'; @import \"@{name}.less\";",
        ".card { background: data-uri('icon.svg'); }",
        ".card { width: image-width('icon.png'); }",
        "@plugin \"plugin\";",
    ] {
        write(&cfg, "unsupported.less", text);
        assert!(
            matches!(
                generated(&styles, &cfg, "unsupported.less"),
                Err(StyleError::Denied)
            ),
            "{text}"
        );
    }
}

#[test]
fn configured_php_handles_legacy_less_features_after_static_permissions_are_checked() {
    let (_temp, mut cfg) = fixture();
    cfg.allow_dirs.push("//style".into());
    cfg.compat_origin = Some("http://127.0.0.1:8081".into());
    fs::write(cfg.doc_root.join("external.less"), ".other {color: green}").unwrap();
    let styles = Styles::new(MEMORY_LIMIT);
    for text in [
        "@dynamicImport: 'variables.less'; @import @dynamicImport;",
        "@name: 'variables'; @import \"@{name}.less\";",
        ".card { background: data-uri('icon.svg'); }",
        ".card { width: image-width('icon.png'); }",
    ] {
        write(&cfg, "legacy.less", text);
        assert!(
            matches!(
                generated(&styles, &cfg, "legacy.less"),
                Err(StyleError::Unsupported)
            ),
            "{text}"
        );
    }
    for text in [
        "@plugin \"plugin\";",
        ".card { background: data-uri('../external.less'); }",
        "@import \"../external.less\"; .card { width: image-width('icon.png'); }",
    ] {
        write(&cfg, "legacy.less", text);
        assert!(
            matches!(
                generated(&styles, &cfg, "legacy.less"),
                Err(StyleError::Denied)
            ),
            "{text}"
        );
    }
}
