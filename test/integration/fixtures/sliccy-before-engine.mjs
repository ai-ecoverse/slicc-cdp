const parse = (text) => {
  if (typeof text !== 'string') return null;
  try {
    return new URL(text);
  } catch {
    return null;
  }
};

const scheme = (u) => u.protocol.slice(0, -1);

const hostOf = (u) => {
  const h = u.hostname.toLowerCase();
  return h.endsWith('.') ? h.slice(0, -1) : h;
};

const originOf = (u) => {
  if (!u?.host) return null;
  return `${scheme(u)}://${hostOf(u)}${u.port ? `:${u.port}` : ''}`;
};

const under = (host, domain) => host === domain || host.endsWith(`.${domain}`);

const zoneLabel = (host, zone) => {
  if (!host.endsWith(`.${zone.domain}`)) return null;
  const label = host.slice(0, -zone.domain.length - 1);
  return label.includes('.') ? null : label;
};

const zoned = (zones, host) =>
  zones.some((zone) => {
    const label = zoneLabel(host, zone);
    return label !== null && !(zone.unprotectedLabels ?? []).includes(label);
  });

export function protectedOrigins(rules, extraOrigins = []) {
  const extra = extraOrigins.map((o) => originOf(parse(o))).filter(Boolean);
  const extraHosts = extraOrigins
    .map((o) => parse(o))
    .filter((u) => u?.host)
    .map(hostOf);
  const zones = rules.zones ?? [];
  const named = (host) =>
    rules.hosts.includes(host) || rules.domains.some((d) => under(host, d)) || zoned(zones, host);
  const zoneAncestor = (host) => zones.some((z) => under(z.domain, host));
  const covers = (host) =>
    [...rules.domains, ...rules.hosts].some((h) => under(h, host)) || zoneAncestor(host);

  const unwrap = (u) => {
    for (let i = 0; u && rules.innerSchemes.includes(scheme(u)) && i < 8; i += 1) {
      u = parse(u.href.slice(u.protocol.length));
    }
    return u;
  };

  const alias = (u) => {
    if (!u || scheme(u) !== 'about' || !rules.aboutScheme) return u;
    if (rules.inheriting.includes(`about:${u.pathname.toLowerCase()}`)) return u;
    return parse(`${rules.aboutScheme}://${u.pathname}${u.search}${u.hash}`) ?? u;
  };

  const exempt = (text) => text === '' || text === 'null' || text === '://';
  const failed = (u) => !u || rules.innerSchemes.includes(scheme(u));
  const unparseable = (text) => !exempt(text) && failed(unwrap(parse(text)));

  const url = (text, { readOnly = false } = {}) => {
    const u = alias(unwrap(parse(text)));
    if (failed(u)) return rules.unparseable === 'protected' && !readOnly && !exempt(text);
    const s = scheme(u);
    if (rules.anySchemes.includes(s)) return true;
    if ((rules.protectedSchemes ?? []).includes(s))
      return !(rules.schemeExceptions ?? []).includes(`${s}://${hostOf(u)}`);
    if (rules.schemes.includes(s) && named(hostOf(u))) return true;
    const o = originOf(u);
    return o !== null && extra.includes(o);
  };

  const inheriting = (text) => {
    if (text === '') return true;
    const u = parse(text);
    return (
      u !== null &&
      scheme(u) === 'about' &&
      rules.inheriting.includes(`about:${u.pathname.toLowerCase()}`)
    );
  };

  const lookalike = (origin) =>
    typeof origin === 'string' &&
    origin.toLowerCase().startsWith('about:') &&
    origin !== 'about://';

  const keptHosts = (rules.keptOrigins ?? [])
    .map((o) => parse(o))
    .filter((u) => u?.host && scheme(u) === 'https' && u.port === '')
    .map(hostOf);
  const keptOrigins = keptHosts.map((h) => `https://${h}`);

  const kept = (text) => {
    const u = parse(text);
    return u !== null && scheme(u) === 'https' && u.port === '' && keptHosts.includes(hostOf(u));
  };

  const keptTarget = ({ url: text, contextOrigin }) =>
    inheriting(text) ? keptOrigins.includes(contextOrigin) : kept(text);

  const target = ({
    url: text,
    previous = false,
    opener,
    type,
    documentURL,
    unreachableURL,
    navigating = false,
    contextOrigin,
  }) => {
    if (type && (rules.targetTypes ?? []).includes(type)) return true;
    if (
      rules.errorPage &&
      documentURL === rules.errorPage.url &&
      unreachableURL === text &&
      !navigating
    )
      return previous;
    if (inheriting(text))
      return previous || opener === 'protected' || opener === 'unknown' || lookalike(contextOrigin);
    return url(text);
  };

  const cookieDomain = (domain) => {
    let d = domain.toLowerCase();
    if (d.startsWith('.')) d = d.slice(1);
    if (d.endsWith('.')) d = d.slice(0, -1);
    if (d === '') return false;
    if (named(d) || covers(d)) return true;
    return extraHosts.some((h) => under(h, d));
  };

  const site = (text) => {
    const u = parse(text);
    return u !== null && rules.schemes.includes(scheme(u)) && zoneAncestor(hostOf(u));
  };

  const storageKey = (key) => {
    const [first, ...rest] = key.split('^');
    if (url(first, { readOnly: true })) return true;
    return rest
      .filter((p) => p.startsWith('0'))
      .map((p) => p.slice(1))
      .some((text) => url(text, { readOnly: true }) || site(text));
  };

  const extensionFrame = (text) => {
    const u = parse(text);
    if (!u || !(rules.extensionFrames?.schemes ?? []).includes(scheme(u))) return false;
    return !extra.includes(originOf(u));
  };

  return { url, target, kept, keptTarget, cookieDomain, storageKey, unparseable, extensionFrame };
}

export function credentialOrigins(rules) {
  const hosts = (rules?.origins ?? [])
    .map((text) => {
      const u = parse(text);
      return u?.host ? hostOf(u) : null;
    })
    .filter(Boolean);

  const hostMatch = (text) => {
    const u = parse(text);
    if (!u || !['http', 'https'].includes(scheme(u))) return false;
    const h = hostOf(u);
    return hosts.includes(h);
  };

  const cookieDomain = (domain) => {
    let d = String(domain ?? '').toLowerCase();
    if (d.startsWith('.')) d = d.slice(1);
    if (d.endsWith('.')) d = d.slice(0, -1);
    if (d === '') return false;
    return hosts.some((h) => under(h, d));
  };

  const topLevelSite = (text) => {
    const u = parse(text);
    if (!u || !['http', 'https'].includes(scheme(u))) return false;
    const site = hostOf(u);
    return hosts.some((h) => under(h, site));
  };

  const storageKey = (key) => {
    const [first, ...rest] = String(key ?? '').split('^');
    if (hostMatch(first)) return true;
    return rest
      .filter((p) => p.startsWith('0'))
      .map((p) => p.slice(1))
      .some((text) => topLevelSite(text));
  };

  return {
    url: hostMatch,
    cookieDomain,
    topLevelSite,
    storageKey,
    hosts: () => [...hosts],
    refusal: () => rules?.refusal ?? '',
  };
}
