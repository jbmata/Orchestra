// This is the only browser-side file that knows about VS Code.
(() => {
  const vscode = acquireVsCodeApi();
  window.orchestraHost = {
    postMessage: message => vscode.postMessage(message),
    subscribe: listener => window.addEventListener('message', event => listener(event.data)),
  };
})();
