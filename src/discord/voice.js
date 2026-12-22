// Who is in the voice call and who is talking, read from Discord's own web
// app and told to its helper (voice.rs) as JSON: "" when not in a call.
// Runs in Discord's page once it has loaded. It only reads: nothing of Discord's
// is changed, and nothing is left on the page.
//
// Discord keeps its state in "stores", each a class with a fixed name. They
// are found among the modules its bundler (webpack) has loaded, by asking the
// bundler for them with an empty chunk, taken off its list again at once.
(() => {
  // The way to the helper, taken off the page before the page can see it.
  const tell = self.molcajeteVoice;
  delete self.molcajeteVoice;
  if (typeof tell !== "function" || self !== top || location.hostname !== "discord.com") return;

  const NEEDED = ["SpeakingStore", "SelectedChannelStore", "VoiceStateStore", "UserStore"];
  // Only for the names a server gives people and channels.
  const NICE = ["GuildMemberStore", "ChannelStore"];

  // The stores among one bundler's modules, or null if it has not all of
  // them.
  const find = (modules) => {
    const stores = {};
    for (const module of modules) {
      const exports = module?.exports;
      if (!exports || typeof exports !== "object") continue;
      for (const key of Object.keys(exports)) {
        let name, value;
        try {
          value = exports[key];
          name = value?.constructor?.displayName;
        } catch {
          continue;
        }
        if (NEEDED.includes(name) || NICE.includes(name)) stores[name] ??= value;
      }
    }
    return NEEDED.every((name) => stores[name]) ? stores : null;
  };

  // Every bundler on the page answers, and each may have stores of its own
  // (the sign-in page's and the app's).
  const look = () => {
    const chunks = self.webpackChunkdiscord_app;
    if (!Array.isArray(chunks)) return [];
    const found = [];
    chunks.push([[Symbol()], {}, (require) => { found.push(Object.values(require.c ?? {})); }]);
    chunks.pop();
    return found.map(find).filter(Boolean);
  };

  // Who is in the call, by these stores; "" for no call.
  const read = ({ SpeakingStore, SelectedChannelStore, VoiceStateStore, UserStore, GuildMemberStore, ChannelStore }) => {
    const id = SelectedChannelStore.getVoiceChannelId();
    if (!id) return "";
    const channel = ChannelStore?.getChannel(id);
    const guild = channel?.guild_id;
    const states = VoiceStateStore.getVoiceStatesForChannel(id) ?? {};
    const people = Object.entries(states).map(([id, state]) => {
      const user = UserStore.getUser(id);
      return {
        id,
        name: (guild && GuildMemberStore?.getNick(guild, id)) || user?.globalName || user?.username || "",
        avatar: user?.avatar ?? null,
        talking: !!SpeakingStore.isSpeaking(id),
        muted: !!(state.mute || state.selfMute || state.suppress),
        deaf: !!(state.deaf || state.selfDeaf),
      };
    });
    return JSON.stringify({ channel: channel?.name ?? "", people });
  };

  // How often to ask (in ms): in a call, out of one, and for the app to come
  // up; how often to look for the stores again out of a call; and how often
  // to say it again with nothing new, so silence means Discord is gone.
  const CALL = 150, IDLE = 1000, WAITING = 4000, AFRESH = 60000, AGAIN = 5000;
  let stores = [], lookedAt = 0, said = null, saidAt = 0;
  const ask = () => {
    let now = "";
    try {
      if (!said && (!stores.length || Date.now() - lookedAt >= AFRESH)) {
        lookedAt = Date.now();
        stores = look();
      }
      for (const set of stores) now ||= read(set);
    } catch {
      stores = [];
    }
    if (now !== said || Date.now() - saidAt >= AGAIN) {
      said = now;
      saidAt = Date.now();
      tell(now);
    }
    setTimeout(ask, now ? CALL : stores.length ? IDLE : WAITING);
  };
  ask();
})();
