import { engine } from './protected.js';

const guard = engine();
export const refusal = guard.refusal;
export const REFUSAL = refusal('surface.protected');
const invalid = refusal('url.invalid');
const failure = refusal('engine.failure');

export function documentDecision(facts, discovered = true, frame = false) {
  try {
    const { url, type, documentURL, unreachableURL, securityOrigin, contextOrigin, originRead } =
      facts;
    const input = {
      url,
      type,
      documentURL,
      unreachableURL,
      securityOrigin,
      contextOrigin,
      originRead,
    };
    const verdict = frame ? guard.frameClass(input) : guard.targetClass(input);
    const scoped = discovered || verdict.role === 'seven' || verdict.role === 'slicc';
    const reason = verdict.role === 'unparseable' ? invalid : REFUSAL;
    if (
      verdict.sealed &&
      (scoped || verdict.role === 'unparseable' || verdict.role === 'ordinary')
    ) {
      return {
        denied: verdict.protected && scoped ? reason : undefined,
        contentDenied: reason,
        origin: verdict.origin ?? '',
      };
    }
    return verdict.protected && scoped ? { denied: reason } : {};
  } catch {
    return { denied: failure };
  }
}

export function documentRefusal(facts, discovered = true, frame = false) {
  return documentDecision(facts, discovered, frame).denied;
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
