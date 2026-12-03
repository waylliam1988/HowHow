export {};

declare global {
  interface DocumentEventMap {
    'howhow-open-file': CustomEvent<{ path: string; line?: number; endLine?: number }>;
    'howhow-fork': CustomEvent<{ message_id: string }>;
    'howhow-load-image': CustomEvent<{ path: string; resolve(blob: Blob): void; reject(error: unknown): void }>;
  }

  interface HTMLElementEventMap {
    'howhow-preview-file': CustomEvent<string>;
  }
}
