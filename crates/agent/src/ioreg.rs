//! Drive counters in the text `ioreg` prints on macOS. Apart from the macOS code so that its test runs everywhere.

/// `"Statistics" = {…,"Bytes (Read)"=123,…,"Bytes (Write)"=456,…}`, one per drive.
pub fn parse(text: &str) -> Option<(u64, u64)> {
    let sum = |key: &str| {
        let mut n = 0u64;
        let mut found = false;
        for (i, _) in text.match_indices(key) {
            let digits: String = text[i + key.len()..].trim_start_matches([' ', '=']).chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u64>() {
                n += v;
                found = true;
            }
        }
        found.then_some(n)
    };
    Some((sum("\"Bytes (Read)\"")?, sum("\"Bytes (Write)\"")?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn adds_up_all_drives() {
        let t = "+-o IOBlockStorageDriver  <class IOBlockStorageDriver>\n    {\n      \"Statistics\" = {\"Operations (Write)\"=9,\"Latency Time (Write)\"=0,\"Bytes (Read)\"=1000,\"Errors (Write)\"=0,\"Bytes (Write)\"=50}\n    }\n+-o IOBlockStorageDriver\n      \"Statistics\" = {\"Bytes (Write)\"=5,\"Bytes (Read)\"=24}\n";
        assert_eq!(super::parse(t), Some((1024, 55)));
        assert_eq!(super::parse("nothing here"), None);
    }
}
