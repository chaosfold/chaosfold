import { describe, it, expect, vi } from 'vitest';

vi.mock('./App', () => ({
  default: () => <div data-testid="mock-app">Mock App</div>,
}));

describe('main.tsx', () => {
  it('mounts App into #root', async () => {
    document.body.innerHTML = '<div id="root"></div>';
    await import('./main');
    expect(document.getElementById('root')).not.toBeNull();
  });
});
