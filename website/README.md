# Parso Documentation Website

Built with [Docusaurus v3](https://docusaurus.io/) and TypeScript.
The existing repository `docs/` directory stays untouched because `src/lib.rs` embeds `docs/dsl.md`, `docs/readers.md`, and `docs/derive.md` as rustdoc doctests.

## Local Development

```bash
cd website
npm install
npm start
```

## Typecheck & Production Build

```bash
cd website
npm run typecheck
npm run build
npm run serve
```

## Adding Translations (Russian, Chinese, Hindi)

English (`en`) is the default locale. The site is already configured with `localeConfigs` for:

- `ru` — Русский
- `zh-Hans` — 简体中文
- `hi` — हिन्दी

All homepage UI copy uses `@docusaurus/Translate`. To add a new locale (for example, `ru`):

1. Add `'ru'` to `i18n.locales` in `docusaurus.config.ts`.
2. Uncomment the `localeDropdown` item in `themeConfig.navbar.items`.
3. Extract UI strings:
   ```bash
   npm run write-translations -- --locale ru
   ```
4. Copy the English docs as a starting point:
   ```bash
   mkdir -p i18n/ru/docusaurus-plugin-content-docs/current
   cp -r docs/* i18n/ru/docusaurus-plugin-content-docs/current/
   ```
5. Translate:
   - `i18n/ru/code.json` (UI & homepage copy)
   - `i18n/ru/docusaurus-theme-classic/navbar.json` & `footer.json`
   - `i18n/ru/docusaurus-plugin-content-docs/current/**` (Markdown pages)
   - `i18n/ru/docusaurus-plugin-content-docs/current.json` (sidebar category labels)
6. Verify all locales build cleanly:
   ```bash
   npm run build
   ```
