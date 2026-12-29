//! Icônes SVG en ligne utilisant `currentColor`.
//!
//! Contrairement à `<img src="...svg">` (où le SVG est isolé du DOM et garde ses
//! couleurs codées en dur, souvent blanches), ces icônes héritent de la couleur CSS
//! (`color`) de leur parent via `currentColor`. Elles s'adaptent donc
//! automatiquement aux thèmes clair et sombre.

use dioxus::prelude::*;

macro_rules! svg_icon {
    ($name:ident, $view_box:literal, { $($svg_attrs:tt)* }, { $($body:tt)* }) => {
        #[component]
        pub fn $name(#[props(default = "icon".to_string())] class: String) -> Element {
            rsx! {
                svg {
                    class: class,
                    view_box: $view_box,
                    "aria-hidden": "true",
                    $($svg_attrs)*
                    $($body)*
                }
            }
        }
    };
}

svg_icon!(IconAccount, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "1.5",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M18 18.7023C18 15.6706 14.5 15 12 15C9.5 15 6 15.6706 6 18.7023M21 12C21 16.9706 16.9706 21 12 21C7.02944 21 3 16.9706 3 12C3 7.02944 7.02944 3 12 3C16.9706 3 21 7.02944 21 12ZM15 9C15 10.6569 13.6569 12 12 12C10.3431 12 9 10.6569 9 9C9 7.34315 10.3431 6 12 6C13.6569 6 15 7.34315 15 9Z" }
    }
);

svg_icon!(IconArrowDown, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M12 5v14m6-6l-6 6m-6-6l6 6" }
    }
);

svg_icon!(IconArrowUp, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M12 5v14m6-8l-6-6m-6 6l6-6" }
    }
);

svg_icon!(IconBook, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "1.5",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M4 19V5a2 2 0 0 1 2-2h13.4a.6.6 0 0 1 .6.6v13.114M6 17h14M6 21h14" }
        path { d: "M6 21a2 2 0 1 1 0-4" }
        path { d: "M9 7h6" }
    }
);

svg_icon!(IconBrokenHeart, "0 0 24 24",
    { fill: "currentColor", },
    {
        path {
            fill_rule: "evenodd",
            clip_rule: "evenodd",
            d: "M10.056 4.231L8 8l4.5 4.5l-1 2.5l3.5-3l-4-4l1.351-1.687a.6.6 0 0 0 .174-.23c1.34-3.19 5.607-3.78 7.763-1.075l.388.488a5.54 5.54 0 0 1-.718 7.65l-7.39 6.365c-.23.197-.344.296-.477.32a.5.5 0 0 1-.182 0c-.133-.024-.248-.123-.477-.32l-7.39-6.364a5.54 5.54 0 0 1-.718-7.651l.388-.488c1.633-2.05 4.478-2.207 6.344-.777",
        }
    }
);

svg_icon!(IconClose, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "m7 7l10 10M7 17L17 7" }
    }
);

svg_icon!(IconHamburger, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M3 12h18M3 6h18M3 18h18" }
    }
);

svg_icon!(IconHash, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M5 9h14M5 15h14M11 4L7 20M17 4l-4 16" }
    }
);

svg_icon!(IconLeaderboard, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "1.5",
        stroke_miterlimit: "10",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M8.67 14H4C2.9 14 2 14.9 2 16V22H8.67V14Z" }
        path { d: "M13.3302 10H10.6602C9.56016 10 8.66016 10.9 8.66016 12V22H15.3302V12C15.3302 10.9 14.4402 10 13.3302 10Z" }
        path { d: "M20.0001 17H15.3301V22H22.0001V19C22.0001 17.9 21.1001 17 20.0001 17Z" }
        path {
            opacity: "0.4",
            d: "M12.5202 2.06982L13.0502 3.12982C13.1202 3.27982 13.3102 3.41982 13.4702 3.43982L14.4302 3.59982C15.0402 3.69982 15.1902 4.1498 14.7502 4.5798L14.0002 5.3298C13.8702 5.4598 13.8002 5.69981 13.8402 5.86981L14.0502 6.78982C14.2202 7.51982 13.8302 7.79983 13.1902 7.41983L12.2902 6.88983C12.1302 6.78983 11.8602 6.78983 11.7002 6.88983L10.8002 7.41983C10.1602 7.79983 9.77023 7.51982 9.94023 6.78982L10.1502 5.86981C10.1902 5.69981 10.1202 5.4498 9.99023 5.3298L9.25023 4.58981C8.81023 4.14981 8.95023 3.7098 9.57023 3.6098L10.5302 3.44983C10.6902 3.41983 10.8802 3.27983 10.9502 3.13983L11.4802 2.0798C11.7702 1.4998 12.2302 1.49982 12.5202 2.06982Z",
        }
    }
);

svg_icon!(IconMinus, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M19 13H5v-2h14z" }
    }
);

svg_icon!(IconPen, "0 0 32 32",
    { fill: "currentColor", },
    {
        path { d: "M27.307 6.107L30 3.414L28.586 2l-2.693 2.693L24.8 3.6a1.933 1.933 0 0 0-2.8 0l-18 18V28h6.4l18-18a1.933 1.933 0 0 0 0-2.8ZM9.6 26H6v-3.6L23.4 5L27 8.6ZM9 11.586L16.586 4L18 5.414L10.414 13z" }
    }
);

svg_icon!(IconPercent, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M7.5 11q-1.45 0-2.475-1.025T4 7.5t1.025-2.475T7.5 4t2.475 1.025T11 7.5T9.975 9.975T7.5 11m0-2q.625 0 1.063-.437T9 7.5t-.437-1.062T7.5 6t-1.062.438T6 7.5t.438 1.063T7.5 9m9 11q-1.45 0-2.475-1.025T13 16.5t1.025-2.475T16.5 13t2.475 1.025T20 16.5t-1.025 2.475T16.5 20m1.063-2.437Q18 17.125 18 16.5t-.437-1.062T16.5 15t-1.062.438T15 16.5t.438 1.063T16.5 18t1.063-.437M5.4 20L4 18.6L18.6 4L20 5.4z" }
    }
);

svg_icon!(IconPlus, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6z" }
    }
);

svg_icon!(IconReload, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M4,12a1,1,0,0,1-2,0A9.983,9.983,0,0,1,18.242,4.206V2.758a1,1,0,1,1,2,0v4a1,1,0,0,1-1,1h-4a1,1,0,0,1,0-2h1.743A7.986,7.986,0,0,0,4,12Zm17-1a1,1,0,0,0-1,1A7.986,7.986,0,0,1,7.015,18.242H8.757a1,1,0,1,0,0-2h-4a1,1,0,0,0-1,1v4a1,1,0,0,0,2,0V19.794A9.984,9.984,0,0,0,22,12,1,1,0,0,0,21,11Z" }
    }
);

svg_icon!(IconShield, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M12 2 4 5v6c0 5 3.4 9.4 8 11 4.6-1.6 8-6 8-11V5l-8-3Z" }
        path { d: "m9 12 2 2 4-4" }
    }
);

svg_icon!(IconSort, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M3 18v-2h6v2zm0-5v-2h12v2zm0-5V6h18v2z" }
    }
);

svg_icon!(IconTotal, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M18 16v2a1 1 0 0 1-1 1H6l6-7l-6-7h11a1 1 0 0 1 1 1v2" }
    }
);

svg_icon!(IconTrophy, "0 0 24 24",
    { fill: "currentColor", },
    {
        path { d: "M7 21v-2h4v-3.1q-1.225-.275-2.187-1.037T7.4 12.95q-1.875-.225-3.137-1.637T3 8V7q0-.825.588-1.412T5 5h2V3h10v2h2q.825 0 1.413.588T21 7v1q0 1.9-1.263 3.313T16.6 12.95q-.45 1.15-1.412 1.913T13 15.9V19h4v2zm0-10.2V7H5v1q0 .95.55 1.713T7 10.8m10 0q.9-.325 1.45-1.088T19 8V7h-2z" }
    }
);

svg_icon!(IconSun, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        circle { cx: "12", cy: "12", r: "4" }
        path { d: "M12 2v2m0 16v2M4.93 4.93l1.41 1.41m11.32 11.32l1.41 1.41M2 12h2m16 0h2M4.93 19.07l1.41-1.41m11.32-11.32l1.41-1.41" }
    }
);

svg_icon!(IconMoon, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" }
    }
);

svg_icon!(IconMonitor, "0 0 24 24",
    {
        fill: "none",
        stroke: "currentColor",
        stroke_width: "2",
        stroke_linecap: "round",
        stroke_linejoin: "round",
    },
    {
        path { d: "M3 4h18a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1zm5 17h8m-4-4v4" }
    }
);
