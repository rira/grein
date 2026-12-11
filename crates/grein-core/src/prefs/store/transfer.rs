use std::collections::BTreeMap;

use rusqlite::{params, TransactionBehavior};

use crate::error::Result;
use crate::prefs::helpers::{detect_format, list_distinct_namespaces, section_matches_filter};
use crate::prefs::policy::{PreferencePolicyRegistry, PreferenceWriteAction};
use crate::prefs::{
    codec_for, ImportReport, SectionPatch, SettingsFormat, SettingsPatch, SettingsSnapshot,
    SETTINGS_VERSION, THEME_NAMESPACE,
};

use super::UserPrefsStore;

impl UserPrefsStore {
    pub fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT namespace, key, value FROM preferences ORDER BY namespace ASC, key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut preferences: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for row in rows {
            let (namespace, key, value) = row?;
            if !section_matches_filter(only_sections, &namespace) {
                continue;
            }
            preferences.entry(namespace).or_default().insert(key, value);
        }
        Ok(SettingsSnapshot {
            version: SETTINGS_VERSION,
            preferences,
        })
    }

    pub fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String> {
        let snapshot = self.export_snapshot(only_sections)?;
        codec_for(format).encode(&snapshot)
    }

    pub fn format_single_section(
        section: &str,
        entries: &BTreeMap<String, String>,
        format: SettingsFormat,
    ) -> Result<String> {
        codec_for(format).encode_section(section, entries)
    }

    pub fn parse_settings_patch(
        raw: &str,
        format: Option<SettingsFormat>,
    ) -> Result<SettingsPatch> {
        let cleaned = raw.trim_start_matches('\u{feff}');
        codec_for(detect_format(cleaned, format)).decode(cleaned)
    }

    pub fn parse_theme_patch(raw: &str, format: Option<SettingsFormat>) -> Result<SettingsPatch> {
        let cleaned = raw.trim_start_matches('\u{feff}');
        codec_for(detect_format(cleaned, format)).decode_theme(cleaned)
    }

    pub fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        self.ensure_writable()?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if replace_all {
            match only_sections {
                Some(secs) => {
                    for ns in list_distinct_namespaces(&tx)? {
                        if section_matches_filter(Some(secs), &ns) {
                            tx.execute(
                                "DELETE FROM preferences WHERE namespace = ?1",
                                params![ns],
                            )?;
                        }
                    }
                }
                None => {
                    tx.execute("DELETE FROM preferences", [])?;
                }
            }
        }

        let mut report = ImportReport::default();
        for (raw_section, sec_patch) in &patch.preferences {
            let (section, _) = PreferencePolicyRegistry::validate_namespace_and_key(raw_section, "_")?;
            if !section_matches_filter(only_sections, section) {
                continue;
            }
            match sec_patch {
                SectionPatch::ResetToDefault => {
                    tx.execute(
                        "DELETE FROM preferences WHERE namespace = ?1",
                        params![section],
                    )?;
                    report.reset_sections += 1;
                }
                SectionPatch::Entries(entries) => {
                    for (raw_key, opt_val) in entries {
                        let (section, key) =
                            PreferencePolicyRegistry::validate_namespace_and_key(section, raw_key)?;
                        match opt_val {
                            None => {
                                tx.execute(
                                    "DELETE FROM preferences WHERE namespace = ?1 AND key = ?2",
                                    params![section, key],
                                )?;
                                report.reset_keys += 1;
                            }
                            Some(value) => {
                                match PreferencePolicyRegistry::apply_write(&tx, section, key, value)?
                                {
                                    PreferenceWriteAction::Upsert(_) => report.updated += 1,
                                    PreferenceWriteAction::Delete => report.reset_keys += 1,
                                }
                            }
                        }
                    }
                }
            }
        }

        tx.commit()?;
        Ok(report)
    }

    pub fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        let patch = Self::parse_settings_patch(raw, format)?;
        self.import_patch(&patch, only_sections, replace_all)
    }

    pub fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport> {
        let patch = Self::parse_theme_patch(raw, format)?;
        self.import_patch(&patch, Some(&[THEME_NAMESPACE.to_string()]), replace_theme)
    }
}
