export const APP_NAME = 'Chaosfold';
export const CLI_BIN = 'chaosfold';
export const DREAM_CMD = '/chaosfold-dream';
export const HOME_DIR_NAME = '.chaosfold';

export const STORAGE_KEYS = {
  space: 'wb_space',
  theme: 'wb_theme',
} as const;

export const HEADERS = {
  space: 'X-Kernel-Space',
  scope: 'X-Kernel-Scope',
} as const;

export const MIME_TYPES = {
  tablePreview: 'application/vnd.kernel.table+json',
  binaryPreview: 'application/vnd.kernel.binary+json',
} as const;
