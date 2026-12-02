//! Application Fluent catalogs and process-locale display text.

use enzui_core::localization::{CatalogBuilder, Localizer};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static SOURCES: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/locales/sources.json")).unwrap_or_default()
});
pub(crate) fn for_locales(locales: Vec<enzui_core::localization::Locale>) -> Localizer {
    let mut builder = CatalogBuilder::default();
    for (locale, resource) in [
        ("en-US", include_str!("../assets/locales/en-US.ftl")),
        ("en-GB", include_str!("../assets/locales/en-GB.ftl")),
        ("de", include_str!("../assets/locales/de.ftl")),
        ("es", include_str!("../assets/locales/es.ftl")),
        ("fr", include_str!("../assets/locales/fr.ftl")),
        ("hu", include_str!("../assets/locales/hu.ftl")),
        ("it", include_str!("../assets/locales/it.ftl")),
        ("nl", include_str!("../assets/locales/nl.ftl")),
        ("pl", include_str!("../assets/locales/pl.ftl")),
        ("pt-BR", include_str!("../assets/locales/pt-BR.ftl")),
        ("sv", include_str!("../assets/locales/sv.ftl")),
    ] {
        if let Err(error) = builder.add_resource(locale, resource) {
            log::error!("application catalog {locale}: {error}");
        }
    }
    Localizer::new(builder.build(), locales, Default::default())
}

// Domain errors retain canonical source values across persistence and worker boundaries.
pub(crate) fn domain_text(source: &str) -> String {
    SOURCES.get(source).map_or_else(
        || source.to_owned(),
        |key| enzui_core::localization::text(key),
    )
}

pub(crate) fn number(value: impl ToString) -> String {
    let value = value.to_string();
    value
        .parse::<enzui_core::localization::Decimal>()
        .ok()
        .and_then(|decimal| {
            enzui_core::localization::current()
                .locale()
                .format_decimal(&decimal)
                .ok()
        })
        .unwrap_or(value)
}

#[cfg(test)]
#[test]
fn read_aloud_messages_resolve_in_the_active_locale() {
    let german = for_locales(vec!["de".parse().expect("locale")]);
    german.scope(|| {
        assert_eq!(domain_text("Read aloud"), "Vorlesen");
        assert_eq!(domain_text("Stop reading"), "Vorlesen beenden");
        assert_eq!(
            domain_text("Select a shorter passage for Read aloud."),
            "Wählen Sie zum Vorlesen einen kürzeren Abschnitt."
        );
    });
}
