// @ts-nocheck
/* eslint-disable */
import { measureIdle } from '../../engine-core/src/testing/idle-measure.js';

import { createEngine } from './index.js';

measureIdle('chromium', createEngine);
