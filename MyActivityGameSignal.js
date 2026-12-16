// @description MyActivity Game Signal: observe Playing locally, never change Discord traffic or status
// @version 1.0.0
// @author MyActivity
// @platform windows
// @enabled true
// @permissions gateway-send

/* This Source Code Form is subject to the Mozilla Public License, v. 2.0.
 * If a copy of the MPL was not distributed with this file, You can obtain
 * one at https://mozilla.org/MPL/2.0/. */


(function () {
  'use strict';
  const KEY = 'game-signal';
  const HEARTBEAT_MS = 6500;
  const nonGames = new Set([
    'spotify', 'apple music', 'youtube music', 'tidal', 'foobar2000',
    'vlc media player', 'visual studio code', 'vs code', 'premid'
  ]);
  const nonPlaying = new Set(['1', '2', '3', '4', '5', 'STREAMING', 'LISTENING', 'WATCHING', 'CUSTOM', 'CUSTOM_STATUS', 'COMPETING']);
  let stopped = false, sample = null, observedAt = 0, unhook;
  const generation = () => Date.now().toString(36) + '-' + (Math.random().toString(36).slice(2) || '0');
  let epoch = generation();

  function write() {
    try {
      // Only a boolean or unknown and local times. No activity names, IDs, sessions or packets.
      phoenix.storage.set(KEY, {
        version: 1, epoch: epoch, playing: sample, observedAt: observedAt, heartbeatAt: Date.now()
      });
    } catch (_) {}
  }

  function normalize(value) { return typeof value === 'string' ? value.trim().toLowerCase() : ''; }

  function classify(activities) {
    if (!Array.isArray(activities)) return null;
    let known = true;
    for (const activity of activities) {
      const t = activity && activity.type;
      const kind = typeof t === 'number' ? String(t) : typeof t === 'string' ? t.toUpperCase() : '';
      if (kind === '0' || kind === 'PLAYING') {
        if (activity.application_id === '383226320970055681' || nonGames.has(normalize(activity.name))) continue;
        return true;
      }
      if (!nonPlaying.has(kind)) known = false;
    }
    return known ? false : null;
  }

  function observe(payload) {
    if (stopped || !payload || typeof payload !== 'object' ||
        !Object.prototype.hasOwnProperty.call(payload, 'activities')) return;
    const value = classify(payload.activities);
    sample = value;
    observedAt = Date.now();
    write();
    // Important: no return payload, no async handler, no mutation or dropping.
  }

  function clear() { sample = null; observedAt = 0; epoch = generation(); write(); }

  async function heartbeat() {
    while (!stopped) {
      await phoenix.sleep(HEARTBEAT_MS);
      if (!stopped) write();
    }
  }

  try {
    unhook = phoenix.gateway.onSend(3, observe);
    phoenix.onUnload(function () {
      stopped = true;
      clear();
      if (typeof unhook === 'function') unhook();
    });
    if (typeof phoenix.onAccountSwitch === 'function') phoenix.onAccountSwitch(clear);
    clear();
    heartbeat().catch(() => {});
  } catch (_) {
    stopped = true;
    if (typeof unhook === 'function') unhook();
  }
})();
