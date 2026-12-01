export function defaultJavaScriptRegexConstructor(pattern: string, options: { lazyCompileLength: number }): RegExp;
export function createJavaScriptRegexEngine(options: { forgiving: boolean; regexConstructor: (pattern: string) => RegExp }): unknown;
