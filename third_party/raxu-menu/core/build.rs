// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=PALMLINE_TRANSLATIONS");
    let dir = std::env::var_os("PALMLINE_TRANSLATIONS").map(PathBuf::from).unwrap_or_else(|| {
        let core = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        [core.join("../translations"), core.join("../../palmline-public/translations")].into_iter().find(|d| d.is_dir()).unwrap_or_else(|| core.join("../translations"))
    });
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect(),
        Err(e) => {
            println!("cargo:warning=no translations ({}: {e}): English only", dir.display());
            Vec::new()
        }
    };
    files.sort();

    let mut out = String::from("pub static LANGS: &[Lang] = &[\n");
    for path in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        let code = path.file_stem().unwrap().to_string_lossy().into_owned();
        if code.eq_ignore_ascii_case("en") {
            continue;
        }
        let fail = |why: String| -> ! { panic!("translations/{code}.toml: {why}") };
        if !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            fail("the file name must be a language code such as de or zh-CN".into());
        }
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| fail(e.to_string()));
        let doc: toml::Table = text.parse().unwrap_or_else(|e: toml::de::Error| fail(e.to_string()));
        let field = |k: &str| doc.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let name = field("language");
        if name.is_empty() {
            fail("needs language = \"<the language's own name>\"".into());
        }
        let Some(table) = doc.get("strings").and_then(|v| v.as_table()) else { fail("needs a [strings] table".into()) };
        let mut strings = BTreeMap::new();
        for (k, v) in table {
            let Some(v) = v.as_str() else { fail(format!("{k:?}: the translation must be text in quotes")) };
            if !v.trim().is_empty() {
                strings.insert(k.as_str(), v);
            }
        }
        writeln!(out, "    Lang {{ code: {code:?}, name: {name:?}, font: {:?}, strings: &[", field("font")).unwrap();
        for (k, v) in strings {
            writeln!(out, "        ({k:?}, {v:?}),").unwrap();
        }
        out.push_str("    ] },\n");
    }
    out.push_str("];\n");
    let dest = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("lang_data.rs");
    std::fs::write(dest, out).unwrap();
}
