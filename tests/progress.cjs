'use strict';
const assert = require('node:assert/strict');
const { tracker } = require('../src/browser.cjs');

// The real tracker, plus checks that hold for every store.
exports.recorder = (saved = [], lists = {}) => {
  const events = [];
  const progress = tracker(saved, event => events.push(JSON.parse(JSON.stringify(event))), lists);
  return {
    progress,
    orders: () => events.filter(event => event.type === 'order'),
    lists: () => Object.fromEntries(events.filter(event => event.type === 'list').map(({key, value}) => [key, value])),
    // Call after a sync that finished: the count must have arrived at the announced total.
    finished() {
      const last = events.filter(event => event.type === 'status').at(-1);
      if (last?.total != null) assert.equal(last.done, last.total);
      for (const event of events) assert.ok(event.total == null || event.done <= event.total, JSON.stringify(event));
      return last;
    },
  };
};
