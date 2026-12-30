use dioxus::prelude::*;

/// Clé `localStorage` partagée avec les scripts inline de `index.html` et
/// `public/landing.html` (qui appliquent le thème avant le premier rendu).
#[cfg(target_arch = "wasm32")]
pub const THEME_STORAGE_KEY: &str = "leaderboule-theme";

/// Mode de thème choisi par l'utilisateur.
///
/// La couleur effective en mode `System` est résolue par le CSS
/// (`color-scheme: light dark` + fonction `light-dark()`), ce qui évite tout
/// décalage d'hydratation entre le rendu serveur et le client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    Light,
    Dark,
    /// Suit `prefers-color-scheme` du navigateur / système d'exploitation (défaut).
    #[default]
    System,
}

impl ThemeMode {
    /// Les trois options proposées dans le sélecteur, dans l'ordre d'affichage.
    pub const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::System];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Clair",
            Self::Dark => "Sombre",
            Self::System => "Système",
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn from_stored(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

/// Change le thème depuis l'interface : met à jour le signal, sauvegarde le choix
/// et applique immédiatement `data-theme` sur `<html>`.
pub fn set_theme(mut theme: Signal<ThemeMode>, mode: ThemeMode) {
    theme.set(mode);
    #[cfg(target_arch = "wasm32")]
    browser::store_and_apply(mode);
}

/// À appeler une seule fois via `use_effect` au montage de `app()` : recharge le
/// choix enregistré (par défaut `System`) et suit les changements du thème système.
pub fn init_theme(_theme: Signal<ThemeMode>) {
    #[cfg(target_arch = "wasm32")]
    browser::init(_theme);
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{ThemeMode, THEME_STORAGE_KEY};
    use dioxus::prelude::*;
    use wasm_bindgen::{prelude::Closure, JsCast};
    use web_sys::{Document, Element, MediaQueryList, Window};

    /// Doivent correspondre à `--color-bg` en clair (`#fff6e7`) et en sombre (`#1a1a1c`).
    const LIGHT_BG_HEX: &str = "#fff6e7";
    const DARK_BG_HEX: &str = "#1a1a1c";

    pub fn init(mut theme: Signal<ThemeMode>) {
        let mode = read_stored();
        store_and_apply(mode);
        if theme() != mode {
            theme.set(mode);
        }

        // Le CSS suit déjà `prefers-color-scheme` instantanément en mode `system`.
        // Ce listener ne sert qu'à mettre à jour la couleur de la barre d'adresse
        // mobile (`<meta name="theme-color">`) quand l'OS change de thème.
        let Some(window) = window() else {
            return;
        };
        let Ok(Some(mq)) = window.match_media("(prefers-color-scheme: dark)") else {
            return;
        };

        let media_query_for_cb: MediaQueryList = mq.clone();
        let closure = Closure::<dyn FnMut()>::new(move || {
            let current = document()
                .and_then(|d| d.document_element())
                .and_then(|el| el.get_attribute("data-theme"))
                .map(|value| ThemeMode::from_stored(&value))
                .unwrap_or_default();
            sync_meta_color(current, &media_query_for_cb);
        });

        if mq
            .add_event_listener_with_callback("change", closure.as_ref().unchecked_ref())
            .is_ok()
        {
            // Le listener vit pendant toute la durée de l'application (un seul par onglet).
            std::mem::forget(closure);
        }
    }

    pub fn store_and_apply(mode: ThemeMode) {
        if let Some(win) = window() {
            if let Ok(Some(storage)) = win.local_storage() {
                let _ = storage.set_item(THEME_STORAGE_KEY, mode.as_str());
            }
        }

        if let Some(html) = document().and_then(|d| d.document_element()) {
            let _ = html.set_attribute("data-theme", mode.as_str());
        }

        if let Some(win) = window() {
            if let Ok(Some(mq)) = win.match_media("(prefers-color-scheme: dark)") {
                sync_meta_color(mode, &mq);
            }
        }
    }

    fn read_stored() -> ThemeMode {
        window()
            .and_then(|win| win.local_storage().ok().flatten())
            .and_then(|storage| storage.get_item(THEME_STORAGE_KEY).ok().flatten())
            .map(|value| ThemeMode::from_stored(&value))
            .unwrap_or_default()
    }

    fn sync_meta_color(mode: ThemeMode, mq: &MediaQueryList) {
        let is_dark = match mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => mq.matches(),
        };

        set_meta_content(
            "meta[name=\"theme-color\"]",
            if is_dark { DARK_BG_HEX } else { LIGHT_BG_HEX },
        );
        set_meta_content(
            "meta[name=\"apple-mobile-web-app-status-bar-style\"]",
            if is_dark {
                "black-translucent"
            } else {
                "default"
            },
        );
    }

    fn set_meta_content(selector: &str, content: &str) {
        if let Some(el) = query_selector(selector) {
            let _ = el.set_attribute("content", content);
        }
    }

    fn window() -> Option<Window> {
        web_sys::window()
    }

    fn document() -> Option<Document> {
        window().and_then(|win| win.document())
    }

    fn query_selector(selector: &str) -> Option<Element> {
        document()
            .and_then(|d| d.query_selector(selector).ok())
            .flatten()
    }
}
