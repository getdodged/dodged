// Dev preview: in a plain browser under `npm run dev` the Tauri backend is
// replaced by the fixture of `tests/screens/preview.ts`, so every screen is
// filled. It runs before `./api` is read (the first import of main.tsx) and
// is removed from the release build (`import.meta.env.DEV` is false there).
if (
  import.meta.env.DEV &&
  !("__TAURI_INTERNALS__" in window) &&
  !location.search.includes("nomock") &&
  // Automated runs bring their own mock (tests/ui, tests/screens); `?mock`
  // forces the preview there too.
  (!navigator.webdriver || location.search.includes("mock"))
) {
  const { installPreview } = await import("../tests/screens/preview");
  installPreview();
}
export {};
