import type {SidebarsConfig} from '@docusaurus/plugin-content-docs';

const sidebars: SidebarsConfig = {
  docsSidebar: [
    'index',
    'quickstart',
    'modes',
    {
      type: 'category',
      label: 'Samples',
      collapsible: true,
      collapsed: false,
      link: {
        type: 'doc',
        id: 'samples/samples-index',
      },
      items: [
        'samples/fintech-invoice',
        'samples/safe-sql',
        'samples/agent-hook-repair',
        'samples/unity-architecture',
        'samples/custom-pack-plugin',
      ],
    },
    'configuration',
    'cli-reference',
  ],
};

export default sidebars;
