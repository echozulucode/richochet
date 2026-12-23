import { chromium, type FullConfig } from '@playwright/test';

import { openApp } from './support';

// Vite can serve the HTML shell before the first module graph is ready.
// Verify a cold start separately so no spec inherits its cost or browser state.
export default async function ready(config: FullConfig): Promise<void> {
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({ baseURL: config.projects[0].use.baseURL });
    // Initial module loading can take as long as Vite startup on Windows.
    // Only this disposable page gets the server startup budget.
    page.setDefaultNavigationTimeout(60_000);
    await openApp(page);
  } finally {
    await browser.close();
  }
}
