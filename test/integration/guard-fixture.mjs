export function origins(fixture) {
  const scheme =
    typeof fixture?.origin === 'string' && fixture.origin.startsWith('https:') ? 'https' : 'http';
  const origin = (host) => `${scheme}://${host}:${fixture.port}`;
  return {
    seven: origin('seven.sliccy.ai'),
    vault: origin('vault.sliccy.ai'),
    'vault-x': origin('vault-x.sliccy.ai'),
    apex: origin('sliccy.ai'),
    preview: origin('main--seven.sliccy.ai'),
    own: origin('client.guard.test'),
    client: origin('client.guard.test'),
    ordinary: origin('plain.guard.test'),
    cross: origin('cross.other.test'),
    idp: origin('ims-na1.adobelogin.com'),
    'idp-stg': origin('ims-na1-stg1.adobelogin.com'),
    'ordinary-same-site': origin('echo.sliccy.ai'),
  };
}

export function browserStartup(launch, report = () => {}) {
  let rowStarted = false;
  let retried = false;
  const retries = [];
  return {
    markRowStarted() {
      rowStarted = true;
    },
    get retries() {
      return retries.map((retry) => ({ ...retry }));
    },
    async start(args, details = {}) {
      try {
        return await launch(args, details);
      } catch (error) {
        if (
          rowStarted ||
          retried ||
          !/^debugging port \d+ did not answer \/json\/version\b/.test(error?.message ?? '')
        )
          throw error;
        retried = true;
        const retry = { ...details, attempt: 1, reason: error.message };
        retries.push(retry);
        report({ ...retry });
        return launch(args, details);
      }
    },
  };
}

export function browserArgs({
  privileged = false,
  siteIsolationOff = false,
  sealedChild = false,
  ignoreCertificateErrors = false,
} = {}) {
  const hosts = [
    'seven.sliccy.ai',
    'vault.sliccy.ai',
    'vault-x.sliccy.ai',
    'sliccy.ai',
    'main--seven.sliccy.ai',
    'echo.sliccy.ai',
    'get.sliccy.ai',
    'client.guard.test',
    'plain.guard.test',
    'same.guard.test',
    'cross.other.test',
    'ims-na1.adobelogin.com',
    'ims-na1-stg1.adobelogin.com',
    'adobe.com',
    'www.adobe.com',
    'exa%20mple.sliccy.ai',
    'xn--1ug.sliccy.ai',
    'xn--a.sliccy.ai',
    'xn--1ug.b.sliccy.ai',
    'xn--a.b.sliccy.ai',
  ];
  return [
    `--host-resolver-rules=${hosts.map((host) => `MAP ${host} 127.0.0.1`).join(', ')}`,
    '--no-proxy-server',
    ...(ignoreCertificateErrors ? ['--ignore-certificate-errors'] : []),
    ...(privileged
      ? []
      : ['--disable-extensions', '--disable-component-extensions-with-background-pages']),
    '--disable-background-networking',
    '--disable-sync',
    '--password-store=basic',
    '--use-mock-keychain',
    ...(siteIsolationOff
      ? ['--disable-site-isolation-trials']
      : sealedChild
        ? ['--site-per-process']
        : []),
    `--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable${sealedChild ? ',LocalNetworkAccessChecks,LocalNetworkAccessRestrictions,LocalNetworkAccessChecksWebRTC,PrivateNetworkAccessSendPreflights,PrivateNetworkAccessRespectPreflightResults' : ''}${privileged ? '' : ',WebUIOmniboxPopup,WebUIOmniboxFullPopup,WebUIOmniboxAimPopup'}${siteIsolationOff ? ',IsolateOrigins,site-per-process' : ''}`,
  ];
}
