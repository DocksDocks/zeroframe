// Sets the theme class before first paint to avoid a light flash in dark mode. A file rather than an inline
// script, so the Content Security Policy can stay at script-src 'self'.
if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
  document.documentElement.classList.add("dark")
}
