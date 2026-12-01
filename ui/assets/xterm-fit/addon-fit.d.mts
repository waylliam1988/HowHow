import type { Terminal } from '../xterm/xterm.mjs';
export class FitAddon {
  activate(terminal: Terminal): void;
  dispose(): void;
  fit(): void;
}
