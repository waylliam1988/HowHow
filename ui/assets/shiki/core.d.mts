export interface Token { content: string; color?: string; fontStyle?: number }
export const createCssVariablesTheme: (options: { name: string; variablePrefix: string; fontStyle: boolean }) => unknown;
export function createHighlighterCoreSync(options: { themes: unknown[]; langs: unknown[]; engine: unknown }): {
  loadLanguageSync(grammar: unknown): void;
  codeToTokens(code: string, options: { lang: string; theme: string; tokenizeTimeLimit: number; tokenizeMaxLineLength: number }): { tokens: Token[][] };
};
