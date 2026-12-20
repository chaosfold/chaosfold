import { describe, it, expect } from 'vitest';
import { render, screen } from '@testing-library/react';
import { ChaosfoldMark } from './ChaosfoldMark';

describe('ChaosfoldMark', () => {
  it('renders Glass Duotone 3D C-Fold SVG on indigo-600 badge with unique gradient IDs', () => {
    render(
      <div>
        <ChaosfoldMark />
        <ChaosfoldMark className="h-9 w-9 rounded-xl custom-brand" />
      </div>
    );

    const marks = screen.getAllByTestId('chaosfold-brand-mark');
    expect(marks).toHaveLength(2);
    expect(marks[0]).toHaveAttribute('class', 'h-7 w-7');
    expect(marks[0]).toHaveAttribute('aria-hidden', 'true');
    expect(marks[1]).toHaveAttribute('class', 'h-9 w-9 rounded-xl custom-brand');

    // Verify 3 shaded isometric facets, 3 luminous crease paths, and unique gradient IDs
    expect(marks[0].querySelectorAll('polygon')).toHaveLength(3);
    expect(marks[0].querySelectorAll('path')).toHaveLength(3);
    const bg0 = marks[0].querySelector('linearGradient')?.getAttribute('id');
    const bg1 = marks[1].querySelector('linearGradient')?.getAttribute('id');
    expect(bg0).toBeTruthy();
    expect(bg1).toBeTruthy();
    expect(bg0).not.toBe(bg1);
    expect(marks[0].querySelector('stop')?.getAttribute('stop-color')).toBe('#4F46E5');
  });
});
