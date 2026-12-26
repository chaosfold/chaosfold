export {
  ApiError,
  bootstrapAuthFromUrl,
  exchangePairCode,
  exchangeToken,
  formatBytes,
  formatDateTime,
  formatShortDate,
  formatUpdatedMeta,
  getActiveSpace,
  setActiveScopeFilter,
  setActiveSpace,
} from './api/client';
export { subscribeEvents } from './api/events';

import { coreApi } from './api/coreApi';
import { dataApi } from './api/dataApi';
import { workApi } from './api/workApi';

export const api = {
  ...coreApi,
  ...workApi,
  ...dataApi,
};
