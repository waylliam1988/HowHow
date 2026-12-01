declare const katex: {
  renderToString(text: string, options: {
    displayMode: boolean; trust: boolean; strict: 'ignore'; throwOnError: boolean;
    maxExpand: number; maxSize: number;
  }): string;
};
export default katex;
