// Trusted runner worker: its own isolate. Invokes the program worker once and
// prints exactly one nonce-tagged terminal envelope. The program cannot read
// the nonce or reach this isolate's console.
const MAX_ENVELOPE = 1 << 20;

export default {
  async test(_ctrl, env) {
    let body;
    try {
      const res = await env.PROGRAM.fetch("http://program/run");
      body = await res.text();
      if (body.length > MAX_ENVELOPE) body = JSON.stringify({ ok: false, code: "result_too_large", path: null });
      JSON.parse(body);
    } catch {
      body = JSON.stringify({ ok: false, code: "program_error", path: null });
    }
    console.log(`BLITZ_TERMINAL ${env.NONCE} ${body}`);
  },
};
