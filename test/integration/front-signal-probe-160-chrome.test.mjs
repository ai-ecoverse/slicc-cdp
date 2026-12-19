import { chromeTest } from './chrome-policy.mjs';
import { probeDetails } from './front-signal-probe.mjs';
import './watchdog.mjs';

for (const headless of [false, true])
  chromeTest(
    `front signals under focus emulation: Chrome 160 ${headless ? 'headless' : 'headed'}`,
    { skip: !process.env.CI, timeout: 590000 },
    () => probeDetails('160', headless)
  );
