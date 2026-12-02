// Runs before first paint so the window never opens in the wrong theme; next-themes takes over
// from here. A file, not an inline script, because the app's content security policy forbids those.
(function () {
  try {
    var t = localStorage.getItem("theme");
    if (t === "dark" || (t !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)) document.documentElement.classList.add("dark");
  } catch (e) {}
})();
