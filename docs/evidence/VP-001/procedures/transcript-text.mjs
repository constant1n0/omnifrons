// The one transcript-safe JSON writer every VP-001 scenario uses
// (vp-s22-scenario.mjs, vp-s26-scenario.mjs, vp-s28-scenario.mjs). No I/O.

/**
 * JSON with every non-ASCII character escaped, so a hostile name or a
 * newline never reaches the transcript raw. Escapes every UTF-16 code unit
 * of a matched code point, so a non-BMP character becomes its surrogate pair
 * (still valid JSON) and never loses its low surrogate.
 */
export function asciiJson(value) {
  return JSON.stringify(value).replace(/[^\x20-\x7e]/gu, (char) => {
    const units = [];
    for (let index = 0; index < char.length; index += 1) units.push(char.charCodeAt(index));
    return units.map((unit) => `\\u${unit.toString(16).padStart(4, '0')}`).join('');
  });
}
