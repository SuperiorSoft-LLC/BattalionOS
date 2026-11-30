// SPDX-License-Identifier: MPL-2.0
//! BOS-POPOUT-CRASH-1 (ticket 27b23a37): a WebView2 iterator must not outlive its collection. `x.Collection()?.GetIterator()?`
//! drops the collection at the end of the line; the iterator does not hold it, so `GetCurrent` read freed memory inside
//! EmbeddedBrowserWebView.dll and the whole OS crashed (0xC0000005) on the first `os_win_list` after "Open in its own window".
//! Reads the sources as text, so it runs without the GUI feature (a real WebView2 cannot run in a unit test).

fn read(p: &str) -> String {
    std::fs::read_to_string(format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The lines (1-based) where `GetIterator` is called on a temporary (the call follows `)` or `?`), not on a named binding.
fn iterators_on_temporaries(src: &str) -> Vec<usize> {
    let mut bad = Vec::new();
    for (i, line) in src.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        let mut rest = code;
        while let Some(at) = rest.find(".GetIterator(") {
            let before = rest[..at].trim_end();
            if before.ends_with(')') || before.ends_with('?') {
                bad.push(i + 1);
            }
            rest = &rest[at + 1..];
        }
    }
    bad
}

#[test]
fn the_guard_finds_an_iterator_of_a_temporary_collection() {
    assert_eq!(iterators_on_temporaries("let it = ext.AssociatedFrameInfos()?.GetIterator()?;"), vec![1]);
    assert_eq!(iterators_on_temporaries("let it = ext.AssociatedFrameInfos().unwrap().GetIterator()?;"), vec![1]);
    assert!(iterators_on_temporaries("let frames = ext.AssociatedFrameInfos()?;\nlet it = frames.GetIterator()?;").is_empty());
    assert!(iterators_on_temporaries("// x()?.GetIterator() in a comment").is_empty());
}

#[test]
fn no_webview2_iterator_outlives_its_collection() {
    let dir = format!("{}/src", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.ends_with(".rs") {
            continue;
        }
        let src = read(&format!("src/{name}"));
        seen += src.matches(".GetIterator(").count();
        let bad = iterators_on_temporaries(&src);
        assert!(bad.is_empty(), "src/{name} lines {bad:?}: bind the collection to a name and keep it alive while its iterator is used");
    }
    assert!(seen > 0, "the renderer-memory walk (native_tauri.rs) iterates frame infos; this guard must see it");
}
