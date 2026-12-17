//! Reading a preset's JSON and its `.info` file, and the `.info` a restore
//! writes.
//!
//! The `.info` rules come from the slicers' own code (Bambu Studio and
//! OrcaSlicer `Preset::save_info`, `PresetCollection::get_user_presets`,
//! `PresetBundle::remove_users_preset`): on a cloud sync the slicer deletes
//! a local preset that the cloud lacks when its `setting_id` is set and its
//! `sync_info` is empty, and uploads one as new when both are empty (and
//! `base_id` is set, or it inherits nothing). So a restored preset gets
//! both cleared and keeps its `base_id`.

/// What Printdex shows of a preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetMeta {
    pub name: String,
    /// The preset it is based on; `None` when empty or missing.
    pub inherits: Option<String>,
}

/// Reads a preset file. `None` when it isn't a JSON object with a `name`
/// and a `version`: the slicer itself drops such files, and a half-written
/// file looks like this too.
pub fn parse_preset(bytes: &[u8]) -> Option<PresetMeta> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let obj = value.as_object()?;
    obj.get("version")?;
    let name = obj.get("name")?.as_str()?.to_owned();
    let inherits = obj
        .get("inherits")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(PresetMeta { name, inherits })
}

/// A slicer's `.info` file next to a preset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoFile {
    pub sync_info: String,
    pub user_id: String,
    pub setting_id: String,
    pub base_id: String,
    pub updated_time: i64,
}

/// Reads `key = value` lines; missing keys stay empty (or 0).
pub fn parse_info(text: &str) -> InfoFile {
    let mut info = InfoFile::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().to_owned();
        match key.trim() {
            "sync_info" => info.sync_info = value,
            "user_id" => info.user_id = value,
            "setting_id" => info.setting_id = value,
            "base_id" => info.base_id = value,
            "updated_time" => info.updated_time = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    info
}

/// The `.info` text for a preset restored into `account` (its folder name;
/// `default` means not signed in) at `now_s` (unix seconds).
pub fn restored_info(captured: Option<&InfoFile>, account: &str, now_s: i64) -> String {
    let user_id = if account == "default" { "" } else { account };
    let base_id = captured.map_or("", |c| c.base_id.as_str());
    format!(
        "sync_info = \nuser_id = {user_id}\nsetting_id = \nbase_id = {base_id}\nupdated_time = {now_s}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_preset_reads_name_and_inherits() {
        let m = parse_preset(
            br#"{"name":"My PLA","inherits":"Bambu PLA Basic @BBL X1C","version":"2.0.0.0"}"#,
        )
        .expect("parses");
        assert_eq!(m.name, "My PLA");
        assert_eq!(m.inherits.as_deref(), Some("Bambu PLA Basic @BBL X1C"));
        let m = parse_preset(br#"{"name":"X","inherits":"","version":"1"}"#).expect("parses");
        assert_eq!(m.inherits, None);
    }

    #[test]
    fn parse_preset_rejects_broken_and_versionless() {
        assert_eq!(parse_preset(br#"{"name":"#), None);
        assert_eq!(parse_preset(br#"{"name":"x"}"#), None);
        assert_eq!(parse_preset(br#"["name"]"#), None);
    }

    #[test]
    fn parse_info_reads_keys() {
        let i = parse_info(
            "sync_info = update\nuser_id = 123\nsetting_id = PFUS1\nbase_id = GFSA04\nupdated_time = 1700\n",
        );
        assert_eq!(i.sync_info, "update");
        assert_eq!(i.user_id, "123");
        assert_eq!(i.setting_id, "PFUS1");
        assert_eq!(i.base_id, "GFSA04");
        assert_eq!(i.updated_time, 1700);
        assert_eq!(parse_info("junk"), InfoFile::default());
    }

    #[test]
    fn restored_info_clears_cloud_ids() {
        let captured = InfoFile {
            sync_info: "update".into(),
            user_id: "123".into(),
            setting_id: "PFUS1".into(),
            base_id: "GFSA04".into(),
            updated_time: 5,
        };
        let text = restored_info(Some(&captured), "456", 1700);
        assert_eq!(
            text,
            "sync_info = \nuser_id = 456\nsetting_id = \nbase_id = GFSA04\nupdated_time = 1700\n"
        );
        let back = parse_info(&text);
        assert!(back.setting_id.is_empty() && back.sync_info.is_empty());
        let text = restored_info(None, "default", 9);
        assert_eq!(
            text,
            "sync_info = \nuser_id = \nsetting_id = \nbase_id = \nupdated_time = 9\n"
        );
    }
}
