//! Hooks partagés par les composants de l'application.

use dioxus::{core::Task, prelude::*};

/// Délai de débounce commun aux champs de recherche.
#[cfg(target_arch = "wasm32")]
const SEARCH_DEBOUNCE_MS: u32 = 300;

/// État d'un champ de recherche : valeur immédiate et requête débouncée.
#[derive(Clone, Copy)]
pub struct DebouncedSearch {
    input: Signal<String>,
    query: Signal<String>,
    task: Signal<Option<Task>>,
    on_change: EventHandler<String>,
}

/// Crée un champ de recherche dont la requête est mise à jour après 300 ms.
pub fn use_debounced_search(on_change: EventHandler<String>) -> DebouncedSearch {
    DebouncedSearch {
        input: use_signal(String::new),
        query: use_signal(String::new),
        task: use_signal(|| None::<Task>),
        on_change,
    }
}

impl DebouncedSearch {
    /// Signal de la valeur affichée dans le champ, mise à jour immédiatement.
    pub fn value(&self) -> Signal<String> {
        self.input
    }

    /// Signal de la requête débouncée à envoyer au serveur.
    pub fn query(&self) -> Signal<String> {
        self.query
    }

    /// Met à jour la valeur immédiate et programme la requête débouncée.
    pub fn set_input(&mut self, value: String) {
        self.input.set(value.clone());
        self.cancel_pending();
        let mut query = self.query;
        let on_change = self.on_change;
        let task = spawn(async move {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(SEARCH_DEBOUNCE_MS).await;
            on_change.call(value.clone());
            query.set(value);
        });
        self.task.set(Some(task));
    }

    /// Efface immédiatement le champ et la requête, et annule le timer.
    pub fn clear(&mut self) {
        if (self.input)().is_empty() && (self.query)().is_empty() {
            return;
        }
        self.cancel_pending();
        self.input.set(String::new());
        self.on_change.call(String::new());
        self.query.set(String::new());
    }

    fn cancel_pending(&mut self) {
        if let Some(task) = self.task.take() {
            task.cancel();
        }
    }
}
