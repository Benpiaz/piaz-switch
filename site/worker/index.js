// The openvibecode.dev Worker. Pages are static files (dist/, served by the
// assets binding without running this code); only /api/* comes here, see
// run_worker_first in wrangler.jsonc.

import { PREFIX, handle, sweep } from "./telemetry.js";

export default {
  async fetch(request, env) {
    const { pathname } = new URL(request.url);
    if (pathname === PREFIX || pathname.startsWith(`${PREFIX}/`)) return handle(request, env);
    return env.ASSETS.fetch(request);
  },

  async scheduled(_controller, env, ctx) {
    if (env.TELEMETRY_DB) ctx.waitUntil(sweep(env.TELEMETRY_DB));
  },
};
