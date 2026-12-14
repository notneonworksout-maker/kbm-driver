/**
 * EvoFox Ronin Rust HID Bridge (WebHID shim for Zen / Firefox / all browsers)
 *
 * Implements the standard `navigator.hid` WebHID API over a local WebSocket
 * connected to the on-demand Rust `/dev/hidraw` backend (`ws://127.0.0.1:3477/ws`).
 */
(function () {
  const WS_URL =
    (location.protocol === 'https:' ? 'wss://' : 'ws://') +
    location.host +
    '/ws';

  let socket = null;
  let socketReadyPromise = null;
  let nextReqId = 1;
  const pendingRequests = new Map();
  const deviceCache = new Map();
  const listeners = {
    connect: new Set(),
    disconnect: new Set(),
  };

  function connectSocket() {
    if (socket && socket.readyState === WebSocket.OPEN) {
      return Promise.resolve(socket);
    }
    if (socketReadyPromise) return socketReadyPromise;

    socketReadyPromise = new Promise((resolve, reject) => {
      const ws = new WebSocket(WS_URL);
      socket = ws;

      ws.addEventListener('open', () => {
        socketReadyPromise = null;
        resolve(ws);
      });

      ws.addEventListener('error', (err) => {
        socketReadyPromise = null;
        reject(new Error('Failed to connect to local Rust HID bridge'));
      });

      ws.addEventListener('close', () => {
        socketReadyPromise = null;
        if (socket === ws) socket = null;
        for (const [, p] of pendingRequests) {
          p.reject(new Error('Rust HID bridge connection closed'));
        }
        pendingRequests.clear();
      });

      ws.addEventListener('message', (ev) => {
        let msg;
        try {
          msg = JSON.parse(ev.data);
        } catch (_) {
          return;
        }

        if (msg.reqId !== undefined && pendingRequests.has(msg.reqId)) {
          const { resolve: res, reject: rej } = pendingRequests.get(msg.reqId);
          pendingRequests.delete(msg.reqId);
          if (msg.ok) res(msg);
          else rej(new Error(msg.error || 'Rust HID command failed'));
          return;
        }

        if (msg.event === 'inputreport') {
          const dev = deviceCache.get(msg.deviceId);
          if (dev && typeof dev.oninputreport === 'function') {
            const bytes = new Uint8Array(msg.data || []);
            dev.oninputreport({
              device: dev,
              reportId: msg.reportId || 0,
              data: new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength),
            });
          }
        } else if (msg.event === 'connect' && msg.device) {
          const dev = upsertDevice(msg.device);
          for (const fn of listeners.connect) {
            try {
              fn({ device: dev });
            } catch (e) {
              console.error(e);
            }
          }
        } else if (msg.event === 'autoSwitchProfile') {
          window.dispatchEvent(new CustomEvent('evofox:autoswitch', { detail: msg }));
        } else if (msg.event === 'disconnect' && msg.deviceId) {
          const dev = deviceCache.get(msg.deviceId);
          if (dev) {
            dev.opened = false;
            for (const fn of listeners.disconnect) {
              try {
                fn({ device: dev });
              } catch (e) {
                console.error(e);
              }
            }
          }
        }
      });
    });

    return socketReadyPromise;
  }

  async function sendCmd(payload) {
    const ws = await connectSocket();
    const reqId = nextReqId++;
    return new Promise((resolve, reject) => {
      pendingRequests.set(reqId, { resolve, reject });
      ws.send(JSON.stringify({ ...payload, reqId }));
    });
  }

  function sendFireAndForget(payload) {
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify(payload));
    }
  }

  class RustHidDevice {
    constructor(info) {
      this.id = info.id;
      this.path = info.path;
      this.vendorId = info.vendorId;
      this.productId = info.productId;
      this.productName = info.productName || 'EvoFox Ronin';
      this.opened = false;
      this.oninputreport = null;
      this.collections = [
        {
          usagePage: info.usagePage,
          usage: info.usage,
          outputReports: [
            {
              reportId: info.reportId || 0,
              items: [{ reportCount: info.reportCount || 64 }],
            },
          ],
        },
      ];
    }

    async open() {
      const res = await sendCmd({ cmd: 'open', deviceId: this.id });
      if (res.device) {
        this.productName = res.device.productName || this.productName;
      }
      this.opened = true;
    }

    async close() {
      try {
        await sendCmd({ cmd: 'close', deviceId: this.id });
      } finally {
        this.opened = false;
      }
    }

    async sendReport(reportId, data) {
      if (!this.opened) {
        throw new Error('HID device is not open');
      }
      const view =
        data instanceof Uint8Array
          ? data
          : new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength);
      await sendCmd({
        cmd: 'sendReport',
        deviceId: this.id,
        reportId: reportId || 0,
        data: Array.from(view),
      });
    }
  }

  function upsertDevice(info) {
    let dev = deviceCache.get(info.id);
    if (!dev) {
      dev = new RustHidDevice(info);
      deviceCache.set(info.id, dev);
    } else {
      dev.vendorId = info.vendorId;
      dev.productId = info.productId;
      dev.productName = info.productName || dev.productName;
    }
    return dev;
  }

  const rustHid = {
    async getDevices() {
      const res = await sendCmd({ cmd: 'list' });
      return (res.devices || []).map(upsertDevice);
    },

    async requestDevice(options) {
      const devices = await this.getDevices();
      if (!options || !options.filters || options.filters.length === 0) {
        return devices;
      }
      return devices.filter((d) =>
        options.filters.some((f) => {
          if (f.vendorId !== undefined && d.vendorId !== f.vendorId) return false;
          if (f.productId !== undefined && d.productId !== f.productId) return false;
          if (
            f.usagePage !== undefined &&
            !d.collections.some((c) => c.usagePage === f.usagePage)
          ) {
            return false;
          }
          if (
            f.usage !== undefined &&
            !d.collections.some((c) => c.usage === f.usage)
          ) {
            return false;
          }
          return true;
        })
      );
    },

    addEventListener(type, fn) {
      if (listeners[type]) listeners[type].add(fn);
    },

    removeEventListener(type, fn) {
      if (listeners[type]) listeners[type].delete(fn);
    },
  };

  // Install the WebHID bridge on navigator.hid so Firefox/Zen works natively
  try {
    Object.defineProperty(navigator, 'hid', {
      value: rustHid,
      configurable: true,
      enumerable: true,
    });
  } catch (e) {
    console.warn('Could not redefine navigator.hid:', e);
  }

  // Expose helper for forwarding UI logs to the Rust log file
  window.__evofoxRustLog = function (level, message) {
    sendFireAndForget({
      cmd: 'uiLog',
      level: String(level || 'info'),
      message: String(message || ''),
    });
  };

  // Eagerly open WebSocket on page load so the Rust auto-shutdown watchdog sees us
  connectSocket().catch((e) => console.warn('[RustHID]', e.message));

  // Keepalive ping every 20s
  setInterval(() => sendFireAndForget({ cmd: 'ping' }), 20000);

  // Close WebSocket cleanly when tab closes so the on-demand Rust app exits
  window.addEventListener('beforeunload', () => {
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.close(1000, 'Tab closed');
    }
  });
})();
