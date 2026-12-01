// Legacy histories retain diagnostic codes; operator prose never needs their prefix.
/** @param {unknown} value */
export function humanError(value) {
  return String(value ?? '').replace(/^[A-Z][A-Za-z0-9_]{2,47}:\s*/, '');
}
