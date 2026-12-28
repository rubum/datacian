import React from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import './styles/tokens.css';
import './styles/global.css';

const container = document.getElementById('root');

if (container) {
  createRoot(container).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
} else {
  // Fail loudly rather than silently rendering nothing.
  const pre = document.createElement('pre');
  pre.textContent = 'Datacian Workbench: mount point #root was not found in index.html';
  document.body.appendChild(pre);
}
