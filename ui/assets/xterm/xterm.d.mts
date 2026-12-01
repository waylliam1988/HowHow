export interface TerminalOptions {
  cursorBlink?: boolean; scrollback?: number; fontSize?: number; fontFamily?: string;
  disableStdin?: boolean; theme?: { background?: string; foreground?: string; cursor?: string };
}
export class Terminal {
  constructor(options: TerminalOptions);
  options: TerminalOptions;
  readonly cols: number;
  readonly rows: number;
  loadAddon(addon: { activate(terminal: Terminal): void; dispose(): void }): void;
  open(element: HTMLElement): void;
  onData(callback: (data: string) => void): { dispose(): void };
  write(data: string | Uint8Array): void;
  writeln(data: string): void;
  focus(): void;
  dispose(): void;
}
