interface TokenBase { raw: string; tokens?: Token[]; text?: string }
type InlineGroup = TokenBase & { type: 'strong' | 'em' | 'del' | 'paragraph' | 'blockquote'; tokens: Token[] };
type TextToken = TokenBase & { type: 'text' | 'html' | 'escape' | 'codespan'; text: string; tokens?: Token[] };
interface TableCell { tokens: Token[] }
export type Token =
  | InlineGroup | TextToken
  | (TokenBase & { type: 'heading'; depth: 1 | 2 | 3 | 4 | 5 | 6; tokens: Token[] })
  | (TokenBase & { type: 'link' | 'image'; text: string; href: string; title: string | null; tokens: Token[] })
  | (TokenBase & { type: 'code'; text: string; lang?: string })
  | (TokenBase & { type: 'mathInline' | 'mathBlock'; text: string })
  | (TokenBase & { type: 'footnoteDefinition'; label: string; text: string })
  | (TokenBase & { type: 'footnoteReference'; label: string; occurrence?: number })
  | (TokenBase & { type: 'list'; ordered: boolean; start: number | ''; loose: boolean; items: { task: boolean; checked?: boolean; tokens: Token[] }[] })
  | (TokenBase & { type: 'table'; align: ('center' | 'left' | 'right' | null)[]; header: TableCell[]; rows: TableCell[][] })
  | (TokenBase & { type: 'br' | 'hr' | 'space' | 'def' });
export const marked: {
  defaults: { gfm?: boolean; breaks?: boolean };
  lexer(text: string, options?: { gfm?: boolean; breaks?: boolean }): Token[] & { links?: Record<string,{ href: string; title?: string }> };
  walkTokens(tokens: Token[], visit: (token: Token) => void): void;
  use(options: { extensions: { name: string; level: 'block' | 'inline'; start(source: string): number; tokenizer(source: string): Token | undefined }[] }): void;
};
