import { engine } from './protected.js';

const guard = engine();
export const refusal = guard.refusal;
export const inheritingDocumentUrl = guard.inheriting;
export const urlOrigin = (url) => guard.urlClass(url).origin;
export const REFUSAL = refusal('surface.protected');
const invalid = refusal('url.invalid');
const failure = refusal('engine.failure');

export function failedUrlRefusal(url, discovered) {
  if (!url) return undefined;
  try {
    const verdict = guard.urlClass(url);
    if (verdict.role === 'unparseable') return invalid;
    return (discovered ? verdict.protected : verdict.role === 'seven' || verdict.role === 'slicc')
      ? REFUSAL
      : undefined;
  } catch {
    return failure;
  }
}

export function documentRefusal(facts, discovered = true, frame = false) {
  try {
    const verdict = frame ? guard.frameClass(facts) : guard.targetClass(facts);
    if (discovered ? !verdict.protected : verdict.role !== 'seven' && verdict.role !== 'slicc') {
      return undefined;
    }
    return verdict.role === 'unparseable' ? invalid : REFUSAL;
  } catch {
    return failure;
  }
}

export function isProtectedUrl(url, discovered = true) {
  return documentRefusal({ url }, discovered) !== undefined;
}

export function refuseProtected(url, discovered = true) {
  const message = documentRefusal({ url }, discovered);
  if (message) throw new Error(message);
}

function cookieSite(site, discovered) {
  const verdict = guard.urlClass(site);
  if (discovered && (verdict.protected || !site)) return true;
  if (verdict.role === 'slicc' || verdict.role === 'seven') return true;
  if (!verdict.origin) return false;
  return guard.cookieDomain(new URL(verdict.origin).hostname);
}

export function cookieProtected(cookie, discovered = true) {
  if (!cookie || typeof cookie !== 'object') return true;
  if (typeof cookie.domain === 'string' && guard.cookieDomain(cookie.domain)) return true;
  if (typeof cookie.url === 'string' && cookieSite(cookie.url, discovered)) return true;
  const site = cookie.partitionKey?.topLevelSite ?? cookie.partitionKey;
  return typeof site === 'string' && cookieSite(site, discovered);
}

export function dropProtectedCookies(cookies, discovered = true) {
  try {
    return Array.isArray(cookies)
      ? cookies.filter((cookie) => !cookieProtected(cookie, discovered))
      : [];
  } catch {
    throw new Error(failure);
  }
}
