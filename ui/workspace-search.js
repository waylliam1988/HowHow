import { normalizeSearch } from './popups.js';

/** @param {{ title: string, path: string }} project @param {string[]} words */
export function rankWorkspace({ title, path }, words) {
  const name = normalizeSearch(title);
  const location = normalizeSearch(path);
  const starts = name.split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  let total = 0;
  for (const word of words) {
    if (name.startsWith(word)) continue;
    const letters = [...word];
    if (name.includes(word)) total += 1;
    else if (starts.some(part => {
      if (!part.startsWith(letters[0] ?? '')) return false;
      let index = 0;
      for (const ch of part) if (ch === letters[index]) index++;
      return index === letters.length;
    })) total += 2;
    else if (location.includes(word)) total += 3;
    else return Infinity;
  }
  return total;
}

/** @param {string[]} projects @param {string[]} titles */
export function projectSuffixes(projects, titles) {
  const segments = projects.map(path => path.split(/[\\/]/).filter(Boolean));
  return segments.map((parts, index) => {
    const peers = segments.filter((_, other) => other !== index && titles[other] === titles[index]);
    if (!peers.length) return undefined;
    for (let size = 1; size <= parts.length; size++) {
      const suffix = parts.slice(-size).join('/');
      if (peers.every(peer => peer.slice(-size).join('/').toLowerCase() !== suffix.toLowerCase())) return suffix;
    }
    return projects[index];
  });
}
