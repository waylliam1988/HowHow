/** @template T @typedef {(value: unknown) => value is T} Guard */
/** @template T @typedef {Guard<T | undefined> & { optional: true }} OptionalGuard */
/** @template G @typedef {G extends Guard<infer T> ? T : never} Checked */
/** @template {Record<string, Guard<unknown>>} S
 * @typedef {{ [K in keyof S as S[K] extends OptionalGuard<unknown> ? never : K]: Checked<S[K]> }
 * & { [K in keyof S as S[K] extends OptionalGuard<unknown> ? K : never]?: Exclude<Checked<S[K]>, undefined> }} Shape
 */

/** @param {unknown} value @returns {value is Record<string, unknown>} */
export function isRecord(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** @param {unknown} value */
export const string = value => typeof value === 'string';
/** @param {unknown} value */
export const boolean = value => typeof value === 'boolean';
/** @param {unknown} value @returns {value is number} */
export const number = value => typeof value === 'number' && Number.isFinite(value);
/** @param {unknown} value @returns {value is number} */
export const count = value => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
/** @param {unknown} value @returns {value is unknown} */
export const unrestricted = value => true;

/** @template {string | number | boolean | null} T @param {T[]} values @returns {Guard<T>} */
export function choice(...values) {
  return /** @returns {value is T} */ (value) => values.some(allowed => allowed === value);
}

/** @template {Guard<unknown>[]} G @param {G} guards @returns {Guard<Checked<G[number]>>} */
export function either(...guards) {
  return /** @returns {value is Checked<G[number]>} */ value => guards.some(guard => guard(value));
}

/** @template T @param {Guard<T>} guard @returns {OptionalGuard<T>} */
export function optional(guard) {
  /** @type {Guard<T | undefined>} */
  const check = value => value === undefined || guard(value);
  /** @type {{ optional: true }} */
  const marker = { optional: true };
  return Object.assign(check, marker);
}

/** @template T @param {Guard<T>} guard @returns {Guard<T | null>} */
export function nullable(guard) {
  return value => value === null || guard(value);
}

/** @template T @param {Guard<T>} guard @returns {Guard<T[]>} */
export function array(guard) {
  return /** @returns {value is T[]} */ value => {
    if (!Array.isArray(value)) return false;
    /** @type {unknown[]} */
    const items = value;
    for (const item of items) if (!guard(item)) return false;
    return true;
  };
}

/** @template T @param {Guard<T>} guard @returns {Guard<Record<string, T>>} */
export function record(guard) {
  return /** @returns {value is Record<string, T>} */ value => isRecord(value) && Object.values(value).every(guard);
}

/** @template {Record<string, Guard<unknown>>} S @param {S} fields @returns {Guard<Shape<S>>} */
export function shape(fields) {
  /** @type {[string, Guard<unknown>][]} */
  const entries = Object.entries(fields);
  return /** @returns {value is Shape<S>} */ value => {
    if (!isRecord(value)) return false;
    return entries.every(([key, guard]) => guard(Object.hasOwn(value, key) ? value[key] : undefined));
  };
}

/** @template T @param {Guard<T>} guard @param {unknown} value @param {string} label */
export function checked(guard, value, label) {
  if (!guard(value)) throw new Error(`${label}的数据格式无效。`);
  return value;
}

/** @template T @param {string | null} text @param {Guard<T>} guard @returns {T | undefined} */
export function storedValue(text, guard) {
  if (text === null) return undefined;
  try {
    const value = JSON.parse(text);
    return guard(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

/** @param {number} ms @returns {Promise<void>} */
export function delay(ms) {
  /** @type {Promise<void>} */
  const pending = new Promise(resolve => setTimeout(() => resolve(), ms));
  return pending;
}

/** @param {unknown} error */
export function errorMessage(error) {
  return error instanceof Error ? error.message : String(error);
}
