// The app's commands and default keys, read from its own source when the site
// builds, so the tables can't drift from it. Anything here that no longer
// matches the source, or that a page leaves out, fails the build.
import { readFileSync } from 'node:fs';
import { parse } from 'smol-toml';
import commandsSource from '../../../crates/narwhal/src/commands.rs?raw';
import configSource from '../../../crates/narwhal/config.toml?raw';

export interface Command {
  id: string;
  title: string;
  group: string;
  /** What to write after the id, for a command that takes an argument. */
  arg?: string;
}

export interface Binding {
  place: string;
  keys: string;
  /** The command as bound, argument included. */
  run: string;
}

/** `ArgKind` in commands.rs. */
const ARGS: Record<string, string> = {
  Folder: 'folder',
  Theme: 'system|light|dark',
  Handle: 'handle',
  Account: 'address',
};

function readCommands(): Command[] {
  const block = commandsSource.match(/^define_commands! \{\n([\s\S]*?)^\}/m)?.[1];
  if (!block) throw new Error('commands.rs: no define_commands! block');
  const out: Command[] = [];
  let group = '';
  for (const line of block.split('\n').map((l) => l.trim())) {
    if (line === '' || line === '}' || line.startsWith('//')) continue;
    const open = line.match(/^"(.+)" \{$/);
    if (open) {
      group = open[1];
      continue;
    }
    const cmd = line.match(/^\w+ "([a-z-]+)" "(.+?)"(?: arg (\w+))?;$/);
    if (!cmd) throw new Error(`commands.rs: can't read this command: ${line}`);
    const [, id, title, kind] = cmd;
    if (kind && !ARGS[kind]) throw new Error(`commands.rs: no words here for ArgKind::${kind}`);
    out.push({ id, title, group, arg: kind && ARGS[kind] });
  }
  return out;
}

function readBindings(): Binding[] {
  const { keys } = parse(configSource) as { keys: Record<string, Record<string, unknown>> };
  return Object.entries(keys).flatMap(([place, table]) =>
    Object.entries(table).map(([key, run]) => {
      if (typeof run !== 'string') {
        throw new Error(`config.toml: keys.${place}."${key}" isn't a single command`);
      }
      return { place, keys: key, run };
    }),
  );
}

export const commands = readCommands();
export const bindings = readBindings();

/** The command a binding runs. */
export function commandOf(binding: Binding): Command {
  const id = binding.run.split(' ')[0];
  const command = commands.find((c) => c.id === id);
  if (!command) throw new Error(`config.toml binds ${binding.keys} to unknown command ${id}`);
  return command;
}

/** Fail unless `page` shows a table for every one of `names`. */
function pageShows(page: string, prop: string, names: string[]) {
  const text = readFileSync(`src/content/docs/${page}`, 'utf8');
  for (const name of new Set(names)) {
    if (!text.includes(`${prop}="${name}"`)) {
      throw new Error(`${page} has no table with ${prop}="${name}"`);
    }
  }
}
pageShows('commands.mdx', 'group', commands.map((c) => c.group));
pageShows('keyboard.mdx', 'place', bindings.map((b) => b.place));

const NAMES: Record<string, string> = {
  escape: 'Esc',
  enter: 'Enter',
  tab: 'Tab',
  space: 'Space',
  delete: 'Del',
  up: '↑',
  down: '↓',
  left: '←',
  right: '→',
  home: 'Home',
  end: 'End',
  pageup: 'PgUp',
  pagedown: 'PgDn',
};
const MODS = {
  mac: { ctrl: '⌃', alt: '⌥', shift: '⇧', mod: '⌘', super: '⌘' },
  other: { ctrl: 'Ctrl', alt: 'Alt', shift: 'Shift', mod: 'Ctrl', super: 'Super' },
} as const;

/** `mod+shift+p` or `g i` as key caps: a list of strokes, each a list of caps. */
export function caps(keys: string, platform: keyof typeof MODS): string[][] {
  return keys.split(' ').map((stroke) => {
    // The key itself may be + or -: `mod++`, `mod+-`.
    const at = stroke.slice(0, -1).lastIndexOf('+');
    const mods = at > 0 ? stroke.slice(0, at).split('+') : [];
    let key = stroke.slice(at > 0 ? at + 1 : 0);
    if (/^[A-Z]$/.test(key)) mods.push('shift');
    key = NAMES[key] ?? key.toUpperCase();
    return [
      ...mods.map((mod) => {
        const name = MODS[platform][mod as keyof typeof MODS.mac];
        if (!name) throw new Error(`unknown modifier ${mod} in ${keys}`);
        return name;
      }),
      key,
    ];
  });
}
