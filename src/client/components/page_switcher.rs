use dioxus::prelude::*;

fn has_next_page(current_page: u64, page_size: u64, total: u64) -> bool {
    current_page.saturating_add(1).saturating_mul(page_size) < total
}

pub(crate) fn should_show_switcher(current_page: u64, total: u64, page_size: u64) -> bool {
    current_page > 0 || total > page_size
}

#[component]
pub fn PageSwitcher(
    current_page: u64,
    total: u64,
    page_size: u64,
    current_page_change: EventHandler<u64>,
) -> Element {
    let has_next = has_next_page(current_page, page_size, total);
    rsx! {
        div { class: "page-switcher-container",
            button { class: "page-switcher-button",
                r#type: "button",
                aria_label: "Première page",
                disabled: current_page == 0,
                onclick: move |_| current_page_change.call(0),
                "<<<"
            }
            button { class: "page-switcher-button",
                r#type: "button",
                aria_label: "Page précédente",
                disabled: current_page == 0,
                onclick: move |_| if current_page > 0 { current_page_change.call(current_page - 1) },
                "<<"
            }
            div { class: "page-switcher-text", aria_live: "polite",
                "{current_page+1}"
            }
            button { class: "page-switcher-button",
                r#type: "button",
                aria_label: "Page suivante",
                disabled: !has_next,
                onclick: move |_| if has_next { current_page_change.call(current_page + 1) },
                ">>"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{has_next_page, should_show_switcher};

    #[test]
    fn next_page_exists_only_when_more_items_remain() {
        assert!(has_next_page(0, 20, 21));
        assert!(!has_next_page(0, 20, 20));
        assert!(!has_next_page(0, 20, 0));
        assert!(has_next_page(1, 20, 41));
        assert!(!has_next_page(1, 20, 40));
        assert!(has_next_page(0, 12, 13));
        assert!(!has_next_page(u64::MAX, 20, u64::MAX));
    }

    #[test]
    fn switcher_stays_visible_when_page_becomes_out_of_range() {
        assert!(should_show_switcher(1, 12, 12));
        assert!(should_show_switcher(1, 0, 12));
        assert!(!should_show_switcher(0, 12, 12));
        assert!(should_show_switcher(0, 13, 12));
    }
}
