export function copyTextWithFallback(text: string): Promise<boolean> {
  if (typeof navigator !== 'undefined' && navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
    return navigator.clipboard.writeText(text).then(
      () => true,
      () => false
    );
  }
  if (typeof document === 'undefined') {
    return Promise.resolve(false);
  }
  const textarea = document.createElement('textarea');
  textarea.value = text;
  textarea.setAttribute('readonly', '');
  textarea.style.position = 'fixed';
  textarea.style.opacity = '0';
  document.body.appendChild(textarea);
  try {
    textarea.select();
    const ok = typeof document.execCommand === 'function' && Boolean(document.execCommand('copy'));
    return Promise.resolve(ok);
  } catch {
    return Promise.resolve(false);
  } finally {
    document.body.removeChild(textarea);
  }
}
