import type { SidebarsConfig } from '@docusaurus/plugin-content-docs';

const sidebars: SidebarsConfig = {
  docsSidebar: [
    {
      type: 'category',
      label: 'Getting Started',
      collapsed: false,
      items: ['intro', 'why-parso', 'installation'],
    },
    {
      type: 'category',
      label: "Backend Engineer's Guide",
      collapsed: false,
      items: [
        'backend/overview',
        'backend/formats-and-serde',
        'backend/logs-and-records',
        'backend/runtime-pipelines',
      ],
    },
    {
      type: 'category',
      label: 'Building Custom Parsers',
      collapsed: false,
      items: [
        'guides/first-parser',
        'guides/using-the-ast',
        'guides/without-ast',
      ],
    },
    {
      type: 'category',
      label: 'Reference',
      collapsed: false,
      items: [
        'reference/parser-macro',
        'reference/errors-and-verification',
      ],
    },
  ],
};

export default sidebars;
