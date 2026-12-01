// Answer YouTube TV's extended MediaSource.isTypeSupported probes the way a
// 4K SDR TV's browser (Cobalt) does: parameters it understands are checked
// against the screen, anything it does not understand is refused.
(function () {
  var MS = window.MediaSource;
  if (!MS || MS.__molcajete) return;
  var native = MS.isTypeSupported.bind(MS);
  // The screen is SDR: an HDR stream would be tone-mapped down, which looks
  // worse than YouTube's own SDR one. PQ is 16 and HLG 18, in VP9's and
  // AV1's codec strings alike.
  function hdr(codecs) {
    return codecs.split(',').some(function (c) {
      var f = c.trim().split('.');
      var tc = f[0] === 'vp09' ? f[6] : f[0] === 'av01' ? f[7] : null;
      return tc === '16' || tc === '18';
    });
  }
  var limits = { width: 3840, height: 2160, framerate: 60, bitrate: 200000000, channels: 2 };
  MS.isTypeSupported = function (type) {
    var parts = String(type).split(';');
    var base = [parts[0]];
    for (var i = 1; i < parts.length; i++) {
      var kv = parts[i].split('=');
      var key = kv[0].trim().toLowerCase();
      var value = (kv[1] || '').trim().replace(/^"|"$/g, '');
      if (key === 'codecs') { if (hdr(value)) return false; base.push(parts[i]); continue; }
      if (key in limits) { var n = Number(value); if (!(n > 0 && n <= limits[key])) return false; continue; }
      if (key === 'eotf') { if (value !== 'bt709') return false; continue; }
      if (key === 'cryptoblockformat') { if (value !== 'subsample') return false; continue; }
      if (key === 'decode-to-texture') { if (value !== 'false') return false; continue; }
      return false;
    }
    return native(base.join(';'));
  };
  MS.__molcajete = true;
})();
