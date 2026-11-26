const { createInterface } = require('node:readline');
const send = message => process.stdout.write(JSON.stringify(message) + '\n');
const notice = params => send({ jsonrpc: '2.0', method: 'task/event', params });
createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  const reply = result => send({ jsonrpc: '2.0', id, result });
  if (method === 'initialize') reply({ protocol_version: 1, server_version: 'fixture', workspace: 'fixture' });
  else if (method === 'agents/list') reply([{ agent: 'codex', installed: true }]);
  else if (method === 'tasks/start') {
    reply({ run_id: 'fixture-run' });
    const frame = Buffer.from(JSON.stringify({ jsonrpc: '2.0', method: 'task/event', params: { type: 'text', run_id: 'fixture-run', text: 'acción 🦀', delta: true } }) + '\n');
    const emoji = frame.indexOf(Buffer.from('🦀'));
    process.stdout.write(frame.subarray(0, emoji + 1));
    setTimeout(() => process.stdout.write(frame.subarray(emoji + 1)), 10);
  } else if (method === 'tasks/cancel') {
    reply({ cancelled: true });
    notice({ type: 'finished', run_id: params.run_id, session_id: null, text: null, error: 'cancelled' });
  } else if (method === 'broken') process.stdout.write('invalid json\n');
  else if (method === 'crash') process.exit(7);
  else send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'method not found' } });
});
