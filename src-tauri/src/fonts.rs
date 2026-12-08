//! The font families installed on this computer, for the text box Font menu.

/// Family names, sorted and without duplicates. Names starting with "." (macOS
/// internal fonts) or "@" (Windows vertical-writing variants) are left out.
pub fn installed_families() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut names: Vec<String> = db
        .faces()
        // the first entry is the English name when the font has one
        .filter_map(|f| f.families.first().map(|(name, _)| name.trim().to_string()))
        .filter(|n| !n.is_empty() && !n.starts_with(['.', '@']))
        .collect();
    names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_each_installed_family_once() {
        let names = super::installed_families();
        // build machines without any fonts are fine; the list just has to be clean
        assert!(names.windows(2).all(|w| w[0] != w[1]));
        assert!(names.iter().all(|n| !n.is_empty() && !n.starts_with(['.', '@'])));
        println!("{} families:\n{}", names.len(), names.join("\n"));
    }
}
