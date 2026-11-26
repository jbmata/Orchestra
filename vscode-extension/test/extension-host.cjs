const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vscode = require('vscode');

exports.run = async () => {
  const target = path.resolve(__dirname, '../../target');
  const extension = vscode.extensions.getExtension('orchestra-local.orchestra-local');
  assert.ok(extension, 'development extension is loaded');
  await extension.activate();
  const commands = await vscode.commands.getCommands();
  assert.ok(commands.includes('orchestra.open'));
  await vscode.commands.executeCommand('orchestra.open');
  const opened = () => vscode.window.tabGroups.all.some(group => group.tabs.some(tab => tab.label === 'Orchestra'));
  for (let retry = 0; retry < 100 && !opened(); retry++) await new Promise(resolve => setTimeout(resolve, 50));
  assert.ok(opened(), 'Orchestra panel opened');
  fs.writeFileSync(path.join(target, 'vscode-smoke-ready'), 'PASS: extension activated and panel opened');
  const deadline = Date.now() + 180_000;
  while (!fs.existsSync(path.join(target, 'vscode-smoke-close')) && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 250));
  }
};
