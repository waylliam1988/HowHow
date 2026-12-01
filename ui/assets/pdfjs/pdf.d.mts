type Matrix = [number, number, number, number, number, number];
interface Viewport { width: number; height: number; transform: Matrix }
export interface RenderTask { promise: Promise<void>; cancel(): void }
export interface Page {
  getViewport(options: { scale: number }): Viewport;
  getTextContent(): Promise<{ items: ({ str: string; transform: Matrix } | { type: string; str?: never })[] }>;
  cleanup(): boolean;
  render(options: { canvasContext: CanvasRenderingContext2D; viewport: Viewport; transform: Matrix | null }): RenderTask;
}
export const GlobalWorkerOptions: { workerSrc: string };
export const Util: { transform(first: Matrix, second: Matrix): Matrix };
export function getDocument(options: {
  data: Uint8Array; isEvalSupported: boolean; useSystemFonts: boolean; enableXfa: boolean;
}): { destroy(): Promise<void>; promise: Promise<{ numPages: number; getPage(index: number): Promise<Page> }> };
