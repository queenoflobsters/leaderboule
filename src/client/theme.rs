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

/// Handle du listener `prefers-color-scheme` installé au montage de l'application.
#[derive(Clone, Default)]
pub struct ThemeListener {
    #[cfg(target_arch = "wasm32")]
    inner: std::rc::Rc<std::cell::RefCell<Option<browser::SystemThemeListener>>>,
}

impl ThemeListener {
    pub fn new() -> Self {
        Self::default()
    }

    /// Retire le listener système s'il est encore installé.
    pub fn clear(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.inner.borrow_mut().take();
        }
    }
}

/// Change le thème depuis l'interface : met à jour le signal et sauvegarde le choix.
/// L'application au DOM (`data-theme`, `theme-color`) est réactive dans `apply_theme`.
pub fn set_theme(mut theme: Signal<ThemeMode>, mode: ThemeMode) {
    theme.set(mode);
    #[cfg(target_arch = "wasm32")]
    browser::store(mode);
}

/// Applique réactivement le mode courant au DOM : attribut `data-theme` et
/// couleur de la barre d'adresse (`theme-color`, barre d'état iOS).
pub fn apply_theme(mode: ThemeMode) {
    #[cfg(target_arch = "wasm32")]
    browser::apply(mode);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = mode;
}

/// À appeler une seule fois au montage de `app()` : recharge le choix enregistré
/// (sans lire le signal pour ne pas réabonner l'effet) et installe le listener
/// système. Un accès `localStorage` impossible conserve le mode courant au lieu
/// de le réinitialiser à `System`.
pub fn init_theme(mut theme: Signal<ThemeMode>, listener: &ThemeListener) {
    #[cfg(target_arch = "wasm32")]
    {
        *listener.inner.borrow_mut() = None;
        if let Some(stored) = browser::read_stored() {
            if *theme.peek() != stored {
                theme.set(stored);
            }
        }
        *listener.inner.borrow_mut() = browser::install_listener();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (&mut theme, listener);
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{ThemeMode, THEME_STORAGE_KEY};
    use wasm_bindgen::{prelude::Closure, JsCast};
    use web_sys::{Document, Element, MediaQueryList, Window};

    /// Doivent correspondre à `--color-bg` en clair (`#fff6e7`) et en sombre (`#1a1a1c`).
    const LIGHT_BG_HEX: &str = "#fff6e7";
    const DARK_BG_HEX: &str = "#1a1a1c";

    pub struct SystemThemeListener {
        mq: MediaQueryList,
        closure: Closure<dyn FnMut()>,
    }

    impl Drop for SystemThemeListener {
        fn drop(&mut self) {
            let _ = self.mq.remove_event_listener_with_callback(
                "change",
                self.closure.as_ref().unchecked_ref(),
            );
        }
    }

    pub fn install_listener() -> Option<SystemThemeListener> {
        // Le CSS suit déjà `prefers-color-scheme` instantanément en mode `system`.
        // Ce listener ne sert qu'à mettre à jour la couleur de la barre d'adresse
        // mobile (`<meta name="theme-color">`) quand l'OS change de thème.
        let mq = window()?
            .match_media("(prefers-color-scheme: dark)")
            .ok()
            .flatten()?;
        let media_query_for_cb: MediaQueryList = mq.clone();
        let closure = Closure::<dyn FnMut()>::new(move || {
            let current = document()
                .and_then(|d| d.document_element())
                .and_then(|el| el.get_attribute("data-theme"))
                .map(|value| ThemeMode::from_stored(&value))
                .unwrap_or_default();
            sync_meta_color(current, &media_query_for_cb);
        });

        mq.add_event_listener_with_callback("change", closure.as_ref().unchecked_ref())
            .ok()?;
        Some(SystemThemeListener { mq, closure })
    }

    pub fn apply(mode: ThemeMode) {
        if let Some(html) = document().and_then(|d| d.document_element()) {
            let _ = html.set_attribute("data-theme", mode.as_str());
        }

        if let Some(win) = window() {
            if let Ok(Some(mq)) = win.match_media("(prefers-color-scheme: dark)") {
                sync_meta_color(mode, &mq);
            }
        }
    }

    pub fn store(mode: ThemeMode) {
        if let Some(win) = window() {
            if let Ok(Some(storage)) = win.local_storage() {
                let _ = storage.set_item(THEME_STORAGE_KEY, mode.as_str());
            }
        }
    }

    pub fn read_stored() -> Option<ThemeMode> {
        let storage = window()?.local_storage().ok().flatten()?;
        let value = storage.get_item(THEME_STORAGE_KEY).ok().flatten()?;
        match value.as_str() {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            "system" => Some(ThemeMode::System),
            _ => None,
        }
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
