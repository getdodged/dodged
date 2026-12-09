// Порядок важен: превью (только dev) подменяет бэкенд до чтения `./api`,
// поэтому приложение подключается после него, а не соседним импортом.
if (import.meta.env.DEV) await import("./previewBoot");
await import("./start");
