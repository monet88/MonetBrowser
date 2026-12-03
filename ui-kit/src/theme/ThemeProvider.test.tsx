import { fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ThemeProvider, useTheme } from './ThemeProvider'

function Probe() {
  const { theme, resolvedTheme, setTheme } = useTheme()
  return (
    <div>
      <span data-testid="theme">{theme}</span>
      <span data-testid="resolved">{resolvedTheme}</span>
      <button type="button" onClick={() => setTheme('dark')}>dark</button>
    </div>
  )
}

describe('ThemeProvider storage key', () => {
  beforeEach(() => {
    localStorage.clear()
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }))
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('reads initial theme from monet.ui-kit-theme and ignores unrelated keys', () => {
    localStorage.setItem('other.ui-kit-theme', 'dark')
    localStorage.setItem('monet.ui-kit-theme', 'light')
    render(<ThemeProvider><Probe /></ThemeProvider>)
    expect(screen.getByTestId('theme')).toHaveTextContent('light')
    expect(screen.getByTestId('resolved')).toHaveTextContent('light')
    expect(document.documentElement.getAttribute('data-theme')).toBe('light')
  })

  it('persists chosen theme under monet.ui-kit-theme', () => {
    render(<ThemeProvider><Probe /></ThemeProvider>)
    fireEvent.click(screen.getByRole('button', { name: 'dark' }))
    expect(localStorage.getItem('monet.ui-kit-theme')).toBe('dark')
    expect(localStorage.getItem('other.ui-kit-theme')).toBeNull()
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark')
  })
})
