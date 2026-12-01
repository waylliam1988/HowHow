interface Chunk {
  content: string;
  fg: string | null;
  bg: string | null;
  decorations: string[];
}
declare const Anser: { ansiToJson(text: string, options: { remove_empty: boolean; json?: boolean }): Chunk[] };
export default Anser;
