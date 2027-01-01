export const APP_NAME = 'Chaosfold';
export const CLI_BIN = 'chaosfold';
export const DREAM_CMD = '/chaosfold-dream';
export const HOME_DIR_NAME = '.chaosfold';

export const STORAGE_KEYS = {
  space: 'wb_space',
  theme: 'wb_theme',
  sidebarExpanded: 'wb_sidebar_expanded',
} as const;

export const HEADERS = {
  space: 'X-Kernel-Space',
  scope: 'X-Kernel-Scope',
  scopeB64: 'X-Kernel-Scope-B64',
  cwd: 'X-Kernel-Cwd',
  cwdB64: 'X-Kernel-Cwd-B64',
} as const;

export const MIME_TYPES = {
  tablePreview: 'application/vnd.kernel.table+json',
  binaryPreview: 'application/vnd.kernel.binary+json',
} as const;
