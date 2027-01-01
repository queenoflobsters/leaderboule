// Applique `data-theme` avant le premier rendu pour éviter tout flash de
// mauvais thème pendant le chargement de la feuille de style ou du WASM.
// Même clé `localStorage` que `src/client/theme.rs`.
(function () {
  var mode = "system";
  try {
    var saved = localStorage.getItem("leaderboule-theme");
    if (saved === "light" || saved === "dark" || saved === "system") mode = saved;
  } catch (_) {}
  document.documentElement.setAttribute("data-theme", mode);
  var media = window.matchMedia("(prefers-color-scheme: dark)");
  function sync() {
    var current = document.documentElement.getAttribute("data-theme") || "system";
    var dark = current === "dark" || (current === "system" && media.matches);
    var themeColor = document.querySelector('meta[name="theme-color"]');
    if (themeColor) themeColor.setAttribute("content", dark ? "#1a1a1c" : "#fff6e7");
    var statusBar = document.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]');
    if (statusBar) statusBar.setAttribute("content", dark ? "black-translucent" : "default");
  }
  sync();
  if (typeof media.addEventListener === "function") {
    media.addEventListener("change", sync);
  } else if (typeof media.addListener === "function") {
    media.addListener(sync);
  }
})();
