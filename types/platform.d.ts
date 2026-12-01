export interface Cell { f?: string; v?: string | number | boolean | Date; w?: string }
export interface CellPosition { r: number; c: number }
export interface CellRange { s: CellPosition; e: CellPosition }
export interface Sheet {
  [address: `${Uppercase<string>}${number}`]: Cell | undefined;
  '!ref'?: string;
  '!merges'?: CellRange[];
  '!rows'?: { hidden?: boolean; hpx?: number }[];
  '!cols'?: { hidden?: boolean; wpx?: number }[];
}
export interface Workbook {
  SheetNames: string[];
  Sheets: Record<string, Sheet>;
  files?: Record<string, { content?: ArrayLike<number> }>;
  Workbook?: { Sheets?: { name: string; Hidden?: number }[] };
}
export interface SheetLibrary {
  read(data: ArrayBuffer, options: { type: 'array'; sheetRows: number; cellStyles?: boolean; bookFiles?: boolean }): Workbook;
  utils: {
    sheet_to_csv(sheet: Sheet): string;
    encode_cell(position: CellPosition): `${Uppercase<string>}${number}`;
    encode_col(index: number): string;
    decode_range(range: string): CellRange;
  };
}
declare global {
  interface Window { XLSX?: SheetLibrary }
  interface ArrayConstructor {
    isArray(value: unknown): value is unknown[];
  }
  interface IDBObjectStore {
    getAll(): IDBRequest<unknown[]>;
  }
  interface JSON {
    parse(text: string): unknown;
  }
  interface Body {
    json(): Promise<unknown>;
  }
}
