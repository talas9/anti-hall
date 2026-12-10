// Orca's default light and dark values for the --orca-* frame variables (from Orca's own
// stylesheet), applied by the harness only. The plugin never ships colours: Orca sets these.
export const TOKENS = {
  light: {
    background: '#ffffff', foreground: '#0a0a0a', card: '#ffffff', 'card-foreground': '#0a0a0a',
    popover: '#ffffff', 'popover-foreground': '#0a0a0a', primary: '#171717', 'primary-foreground': '#fafafa',
    secondary: '#f5f5f5', 'secondary-foreground': '#171717', muted: '#f5f5f5', 'muted-foreground': '#696969',
    accent: '#f5f5f5', 'accent-foreground': '#171717', destructive: '#e40014', 'destructive-foreground': '#ffffff',
    border: '#e5e5e5', input: '#e5e5e5', ring: '#a1a1a1'
  },
  dark: {
    background: '#0a0a0a', foreground: '#f0f0f0', card: '#171717', 'card-foreground': '#f0f0f0',
    popover: '#171717', 'popover-foreground': '#f0f0f0', primary: '#e5e5e5', 'primary-foreground': '#171717',
    secondary: '#262626', 'secondary-foreground': '#f0f0f0', muted: '#262626', 'muted-foreground': '#acacac',
    accent: '#404040', 'accent-foreground': '#f0f0f0', destructive: '#ff6568', 'destructive-foreground': '#450a0a',
    border: '#ffffff12', input: '#ffffff26', ring: '#737373'
  }
}

export function applyTokens(doc, theme) {
  const root = doc.documentElement
  root.classList.add(theme)
  for (const [name, value] of Object.entries(TOKENS[theme])) root.style.setProperty(`--orca-${name}`, value)
  root.style.setProperty('--orca-radius', '0.625rem')
  root.style.setProperty('--orca-font-sans', '-apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif')
  root.style.setProperty('--orca-font-mono', '"SF Mono", ui-monospace, Menlo, monospace')
}
