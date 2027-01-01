//! Contexte partagé des informations d'accès de l'utilisateur connecté.

use std::{cell::RefCell, rc::Rc};

use dioxus::{core::Task, prelude::*};

use crate::{
    api::{
        db::current_user::{self, AccessInfo},
        error::AppError,
    },
    client::route::Route,
};

/// Informations d'accès partagées entre la barre de navigation et les pages protégées.
///
/// Le chargement initial est résolu une seule fois au montage de la mise en page.
/// Les rafraîchissements ultérieurs sont non suspensifs et conservent la dernière
/// valeur connue tant que la nouvelle requête n'a pas abouti.
#[derive(Clone, Copy)]
pub struct AccessContext {
    state: Signal<Option<Result<AccessInfo, AppError>>>,
    refresh_signal: Signal<u64>,
}

impl AccessContext {
    /// Dernière valeur connue des informations d'accès.
    pub fn current(&self) -> Option<Result<AccessInfo, AppError>> {
        (self.state)()
    }

    /// Demande un rechargement des informations d'accès sans suspendre la mise en page.
    pub fn refresh(&mut self) {
        self.refresh_signal += 1;
    }
}

/// Fournit [`AccessContext`] et gère son chargement initial puis ses rafraîchissements.
///
/// À appeler dans le composant de mise en page (la `Navbar`) pour que toutes les
/// pages enfants partagent le même état d'accès.
pub fn use_access_context() -> Result<AccessContext, RenderError> {
    let nav = use_navigator();
    let initial_access =
        use_server_future(move || async move { current_user::get_access().await })?;
    let initial_value = initial_access();
    let state = use_signal(move || initial_value);
    let refresh_signal = use_signal(|| 0u64);
    let context = use_context_provider(|| AccessContext {
        state,
        refresh_signal,
    });
    let refresh_task = use_hook(|| Rc::new(RefCell::new(Option::<Task>::None)));

    use_effect(move || {
        let request = (context.refresh_signal)();
        if request == 0 {
            return;
        }
        if let Some(task) = refresh_task.borrow_mut().take() {
            task.cancel();
        }
        let mut state = context.state;
        let task = spawn(async move {
            match current_user::get_access().await {
                Ok(info) => state.set(Some(Ok(info))),
                Err(error) if error.requires_login() => state.set(Some(Err(error))),
                Err(_) => {}
            }
        });
        *refresh_task.borrow_mut() = Some(task);
    });

    use_effect(move || {
        if matches!(context.current(), Some(Err(error)) if error.requires_login()) {
            nav.replace(Route::Login);
        }
    });

    Ok(context)
}
