import { themes as prismThemes } from 'prism-react-renderer';
import type { Config } from '@docusaurus/types';
import type * as Preset from '@docusaurus/preset-classic';

const config: Config = {
  title: 'Parso',
  tagline: 'Checked parsers, typed formats, and runtime grammars for Rust',
  favicon: 'img/favicon.svg',

  url: 'https://npatsakula.github.io',
  baseUrl: '/parso/',
  organizationName: 'npatsakula',
  projectName: 'parso',
  trailingSlash: false,

  onBrokenLinks: 'throw',

  markdown: {
    mermaid: true,
    hooks: {
      onBrokenMarkdownLinks: 'throw',
    },
  },

  themes: ['@docusaurus/theme-mermaid'],

  i18n: {
    defaultLocale: 'en',
    locales: ['en'],
    // Ready for next locales: 'ru', 'zh-Hans', 'hi'
    localeConfigs: {
      en: { label: 'English', htmlLang: 'en-US' },
      ru: { label: 'Русский', htmlLang: 'ru-RU' },
      'zh-Hans': { label: '简体中文', htmlLang: 'zh-Hans' },
      hi: { label: 'हिन्दी', htmlLang: 'hi-IN' },
    },
  },

  presets: [
    [
      'classic',
      {
        docs: {
          sidebarPath: './sidebars.ts',
          routeBasePath: 'docs',
          editUrl: 'https://github.com/npatsakula/parso/edit/master/website/',
        },
        blog: false,
        theme: {
          customCss: './src/css/custom.css',
        },
      } satisfies Preset.Options,
    ],
  ],

  themeConfig: {
    colorMode: {
      respectPrefersColorScheme: true,
    },
    navbar: {
      title: 'Parso',
      logo: {
        alt: 'Parso Logo',
        src: 'img/logo.svg',
      },
      items: [
        {
          type: 'docSidebar',
          sidebarId: 'docsSidebar',
          position: 'left',
          label: 'Guide',
        },
        {
          to: '/docs/backend/overview',
          position: 'left',
          label: 'Backend Recipes',
        },
        {
          to: '/docs/reference/parser-macro',
          position: 'left',
          label: 'parser! Reference',
        },
        // Uncomment when adding 'ru', 'zh-Hans', or 'hi' to i18n.locales:
        // {
        //   type: 'localeDropdown',
        //   position: 'right',
        // },
        {
          href: 'https://github.com/npatsakula/parso',
          label: 'GitHub',
          position: 'right',
        },
      ],
    },
    footer: {
      style: 'dark',
      links: [
        {
          title: 'Docs',
          items: [
            { label: 'What is Parso?', to: '/docs/intro' },
            { label: 'Why Not Other Tools?', to: '/docs/why-parso' },
            { label: 'Installation', to: '/docs/installation' },
          ],
        },
        {
          title: 'Guides',
          items: [
            { label: 'Backend Services', to: '/docs/backend/overview' },
            { label: 'First Parser', to: '/docs/guides/first-parser' },
            { label: 'Without an AST', to: '/docs/guides/without-ast' },
            { label: 'parser! Keywords', to: '/docs/reference/parser-macro' },
          ],
        },
        {
          title: 'Project',
          items: [
            {
              label: 'GitHub',
              href: 'https://github.com/npatsakula/parso',
            },
            {
              label: 'Benchmarks',
              href: 'https://github.com/npatsakula/parso/blob/master/BENCHMARKS.md',
            },
            {
              label: 'Formal Verification',
              href: 'https://github.com/npatsakula/parso/blob/master/docs/verification.md',
            },
          ],
        },
      ],
      copyright: `Copyright © ${new Date().getFullYear()} Parso contributors. Built with Docusaurus.`,
    },
    prism: {
      theme: prismThemes.github,
      darkTheme: prismThemes.dracula,
      additionalLanguages: ['rust', 'toml', 'json', 'bash'],
    },
  } satisfies Preset.ThemeConfig,
};

export default config;
