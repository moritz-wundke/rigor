import type {Config} from '@docusaurus/types';
import type * as Preset from '@docusaurus/preset-classic';
import {themes as prismThemes} from 'prism-react-renderer';

const config: Config = {
  title: 'Rigor',
  tagline: 'Deterministic Process-in-the-Loop verification for AI agents and LLMs — running in 5 minutes.',
  favicon: 'img/logo.svg',

  url: process.env.DOCS_URL || 'https://moritz-wundke.github.io',
  baseUrl: process.env.DOCS_BASE_URL || '/rigor/',

  organizationName: 'moritz-wundke',
  projectName: 'rigor',
  trailingSlash: false,

  onBrokenLinks: 'throw',

  i18n: {
    defaultLocale: 'en',
    locales: ['en'],
  },

  markdown: {
    mermaid: true,
    format: 'detect',
    hooks: {
      onBrokenMarkdownLinks: 'throw',
    },
  },
  themes: [
    '@docusaurus/theme-mermaid',
    [
      '@easyops-cn/docusaurus-search-local',
      {
        hashed: true,
        docsDir: '../docs',
        docsRouteBasePath: '/docs',
        indexDocs: true,
        indexBlog: false,
        indexPages: true,
        highlightSearchTermsOnTargetPage: true,
        explicitSearchResultPath: true,
        searchBarShortcutHint: true,
        searchBarShortcutKeymap: 'mod+k',
      },
    ],
  ],

  presets: [
    [
      'classic',
      {
        docs: {
          path: '../docs',
          routeBasePath: 'docs',
          sidebarPath: './sidebars.ts',
          editUrl: ({docPath}) =>
            `https://github.com/moritz-wundke/rigor/tree/main/docs/${docPath}`,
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
      defaultMode: 'dark',
      respectPrefersColorScheme: true,
    },
    navbar: {
      title: 'Rigor',
      logo: {
        alt: 'Rigor Logo',
        src: 'img/logo.svg',
      },
      items: [
        {
          type: 'docSidebar',
          sidebarId: 'docsSidebar',
          position: 'left',
          label: 'Docs',
        },
        {
          to: '/docs/samples',
          label: 'Samples',
          position: 'left',
        },
        {
          to: '/docs/cli-reference',
          label: 'CLI',
          position: 'left',
        },
        {
          href: 'https://github.com/moritz-wundke/rigor/releases',
          label: 'Releases',
          position: 'right',
        },
        {
          href: 'https://github.com/moritz-wundke/rigor',
          label: '★ Star',
          position: 'right',
          className: 'navbar-github-star',
          'aria-label': 'Star Rigor on GitHub',
        },
        {
          type: 'search',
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
            {label: 'Introduction', to: '/docs'},
            {label: '5-Minute Quickstart', to: '/docs/quickstart'},
            {label: '4 Ways to Run', to: '/docs/modes'},
            {label: 'Samples', to: '/docs/samples'},
          ],
        },
        {
          title: 'Reference',
          items: [
            {label: 'Configuration & Validator Packs', to: '/docs/configuration'},
            {label: 'CLI & Wire Protocol', to: '/docs/cli-reference'},
          ],
        },
        {
          title: 'Project',
          items: [
            {label: 'GitHub Repository', href: 'https://github.com/moritz-wundke/rigor'},
            {label: 'Prebuilt Binaries', href: 'https://github.com/moritz-wundke/rigor/releases'},
          ],
        },
      ],
      copyright: `Copyright © ${new Date().getFullYear()} Rigor Contributors · Released under the MIT License`,
    },
    prism: {
      theme: prismThemes.github,
      darkTheme: prismThemes.dracula,
      additionalLanguages: ['bash', 'toml', 'json', 'rust', 'sql', 'python', 'csharp'],
    },
  } satisfies Preset.ThemeConfig,
};

export default config;
