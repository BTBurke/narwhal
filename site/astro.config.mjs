import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightLinksValidator from 'starlight-links-validator';

// Served at https://narwhal.at/docs/ by Caddy (docs/deploying.md).
export default defineConfig({
  site: 'https://narwhal.at',
  base: '/docs',
  // Pages are folders, linked with the slash. `ignore` only makes the dev server
  // answer /docs as well; on the site Caddy redirects to /docs/.
  trailingSlash: 'ignore',
  // The command and key tables are read from crates/, the logo from brand/.
  vite: { server: { fs: { allow: ['..'] } } },
  integrations: [
    starlight({
      title: 'Narwhal',
      description: 'Narwhal is a native, keyboard-driven email client for the Atmosphere.',
      logo: {
        light: '../brand/narwhal-lockup.svg',
        dark: '../brand/narwhal-lockup-reverse.svg',
        alt: 'Narwhal',
        replacesTitle: true,
      },
      customCss: ['@fontsource-variable/inter', '@fontsource/fredoka/700.css', './src/styles/narwhal.css'],
      // A link to a page or heading that doesn't exist fails the build.
      plugins: [starlightLinksValidator()],
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: 'https://narwhal.at/og.png' } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
        {
          tag: 'meta',
          attrs: { property: 'og:image:alt', content: 'Narwhal: native email client for the Atmosphere' },
        },
        { tag: 'meta', attrs: { name: 'twitter:image', content: 'https://narwhal.at/og.png' } },
        // Before the page draws, so keys never flash the other platform's names.
        {
          tag: 'script',
          content: `{
            let keys;
            try { keys = localStorage.getItem('narwhal-keys'); } catch {}
            document.documentElement.dataset.keys =
              keys ?? (/Mac|iPhone|iPad/.test(navigator.platform) ? 'mac' : 'other');
          }`,
        },
      ],
      sidebar: [
        { label: 'Using Narwhal', items: ['install', 'commands', 'keyboard', 'configuration'] },
        { label: 'Background', items: ['where-mail-lives', 'atmosphere'] },
        {
          label: 'Project',
          items: [
            'roadmap',
            { label: 'Source', link: 'https://tangled.org/rtw.run/narwhal' },
            { label: 'Report an issue', link: 'https://tangled.org/rtw.run/narwhal/issues' },
          ],
        },
      ],
    }),
  ],
});
