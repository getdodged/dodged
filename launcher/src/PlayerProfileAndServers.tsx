import { useCallback, useEffect, useRef, useState } from "react";
import * as api from "./api";
import Address from "./Address";
import { start } from "./format";
import { t } from "./i18n";
import { base64, shrink } from "./pageImage";
import Select from "./Select";
import { nicknameProblem } from "./text";
import { inSight, onSight } from "./visibility";

/** A ping this slow is shown in the colour of a warning; a quicker one is plain. */
const SLOW_PING = 150;

/** «Игровой профиль»: the nickname and the avatar games see, the DODGED ID.
 * It stands on the account page beside the wallet card. */
export function PlayerProfile({
  profile,
  onProfileChange,
}: {
  profile: api.ProfileView | null;
  onProfileChange: (profile: api.ProfileView) => void;
}) {
  const [nickname, setNickname] = useState(profile?.nickname ?? "");
  const [avatarPreview, setAvatarPreview] = useState<string | null | undefined>(
    undefined,
  );
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (profile) {
      setNickname(profile.nickname);
      setAvatarPreview(undefined);
    }
  }, [profile?.account, profile?.nickname, profile?.avatarBlake3]);

  const handleSave = async () => {
    if (!api.desktop || saving) return;
    setSaving(true);
    setError(null);
    setMessage(null);
    try {
      const updated = await api.setProfile(
        nickname,
        avatarPreview === undefined ? null : avatarPreview,
      );
      onProfileChange(updated);
      setAvatarPreview(undefined);
      setMessage(t("Профиль сохранён на этом компьютере."));
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const currentAvatar =
    avatarPreview !== undefined ? avatarPreview : profile?.avatarDataUrl;
  const nicknameError = nickname ? nicknameProblem(nickname) : null;
  // «Сохранить» stands only while there is something to save.
  const dirty =
    nickname !== (profile?.nickname ?? "") || avatarPreview !== undefined;

  return (
    <section
      className="detail-card profile-card"
      aria-label={t("Игровой профиль DODGED")}
    >
      <div className="card-head">
        <h2>{t("Игровой профиль")}</h2>
      </div>
      <div className="profile-editor">
        <div className="profile-avatar-side">
          {/* The avatar is the button that picks a new one: «Сменить» on it. */}
          <button
            type="button"
            className="profile-avatar"
            disabled={!api.desktop || saving}
            onClick={() => fileRef.current?.click()}
          >
            {currentAvatar ? (
              <img src={currentAvatar} alt="" />
            ) : (
              <b aria-hidden="true">
                {nickname.trim().charAt(0).toUpperCase() || "?"}
              </b>
            )}
            <span>{t("Сменить")}</span>
          </button>
          {currentAvatar && (
            <button
              type="button"
              className="text-button"
              disabled={!api.desktop || saving}
              onClick={() => setAvatarPreview("")}
            >
              {t("Сбросить")}
            </button>
          )}
        </div>
        <div className="profile-fields">
          <div className="field">
            <label htmlFor="profile-nickname">{t("Никнейм в играх")}</label>
            <input
              id="profile-nickname"
              value={nickname}
              onChange={(e) => setNickname(e.target.value)}
              placeholder={t("Ваш никнейм")}
              aria-invalid={nicknameError ? true : undefined}
              aria-describedby={
                nicknameError ? "profile-nickname-note" : undefined
              }
            />
            {nicknameError && (
              <p id="profile-nickname-note" className="field-note bad">
                {nicknameError}
              </p>
            )}
          </div>
          {profile && (
            <div className="field">
              <span>DODGED ID</span>
              <Address value={profile.account} what="DODGED ID" />
            </div>
          )}
        </div>
      </div>
      <input
        ref={fileRef}
        type="file"
        accept="image/png,image/webp,image/jpeg"
        hidden
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (!f) return;
          e.target.value = "";
          void shrink(f, "avatar")
            .then(async (avatar) => {
              setAvatarPreview(
                `data:${avatar.type};base64,${await base64(avatar)}`,
              );
              setError(null);
            })
            .catch((err) =>
              setError(err instanceof Error ? err.message : String(err)),
            );
        }}
      />
      {message && (
        <p className="notice good" role="status">
          {message}
        </p>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
      {dirty && (
        <div className="actions">
          <button
            type="button"
            className="accent-button"
            disabled={
              !api.desktop || saving || nicknameProblem(nickname) !== null
            }
            aria-busy={saving || undefined}
            onClick={() => void handleSave()}
          >
            {saving ? t("Сохраняем…") : t("Сохранить")}
          </button>
        </div>
      )}
    </section>
  );
}

/** «Браузер серверов»: servers across all library games by default (or one
 * chosen game), «Подключиться» launches the server's game. */
export function ServerBrowser({
  games,
}: {
  /** Library games: the browser looks up and joins servers across all of them or the chosen one. */
  games: api.LibraryGame[];
}) {
  const [customAddr, setCustomAddr] = useState("");
  const [extraAddrs, setExtraAddrs] = useState<string[]>([]);
  // `null` means «Все игры» (default).
  const [gameKey, setGameKey] = useState<string | null>(null);
  const [serverView, setServerView] = useState<{
    gameKey: string | null;
    servers: api.GameServerEntry[];
    loading: boolean;
    error: string | null;
  }>({ gameKey: null, servers: [], loading: false, error: null });
  const serverRequest = useRef(0);
  const {
    servers,
    loading: loadingServers,
    error: serverError,
  } = serverView.gameKey === gameKey
    ? serverView
    : { servers: [], loading: api.desktop, error: null };
  const [joining, setJoining] = useState<string | null>(null);
  // The answer to «Подключиться»: shown in the row of that server.
  const [joined, setJoined] = useState<{
    address: string;
    text: string;
    error: boolean;
  } | null>(null);
  const joinRequest = useRef(0);
  const selectedGame = games.find((game) => game.gameKey === gameKey) ?? null;
  const active = api.desktop && (games.length > 0 || extraAddrs.length > 0);

  const refreshServers = useCallback(async () => {
    if (!api.desktop) return;
    const request = ++serverRequest.current;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    setServerView((previous) => ({
      gameKey,
      servers: previous.gameKey === gameKey ? previous.servers : [],
      loading: true,
      error: null,
    }));
    try {
      const list = await Promise.race([
        api.serversQuery(extraAddrs, gameKey ?? undefined),
        new Promise<never>((_, reject) => {
          timeout = setTimeout(
            () =>
              reject(
                new Error(t("Поиск серверов занял слишком много времени.")),
              ),
            10000,
          );
        }),
      ]);
      if (request === serverRequest.current) {
        setServerView({ gameKey, servers: list, loading: false, error: null });
      }
    } catch (error) {
      if (request === serverRequest.current) {
        setServerView({
          gameKey,
          servers: [],
          loading: false,
          error: String(error),
        });
      }
    } finally {
      if (timeout !== undefined) clearTimeout(timeout);
    }
  }, [extraAddrs, gameKey]);

  useEffect(() => {
    let stopped = false;
    let inFlight = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    };
    const schedule = () => {
      clear();
      if (!stopped && active && inSight()) {
        timer = setTimeout(() => void poll(), 5000);
      }
    };
    const poll = async () => {
      if (stopped || inFlight || !inSight()) return;
      clear();
      inFlight = true;
      try {
        await refreshServers();
      } finally {
        inFlight = false;
      }
      schedule();
    };
    if (active) {
      void poll();
    } else {
      setServerView({ gameKey, servers: [], loading: false, error: null });
    }
    const unsight = onSight(() => {
      if (!active) return;
      clear();
      if (inSight()) void poll();
    });
    return () => {
      stopped = true;
      ++serverRequest.current;
      clear();
      unsight();
    };
  }, [refreshServers, active]);

  useEffect(() => {
    if (gameKey !== null && !games.some((game) => game.gameKey === gameKey)) {
      setGameKey(null);
    }
  }, [games, gameKey]);

  useEffect(() => {
    setJoining(null);
    setJoined(null);
    return () => {
      ++joinRequest.current;
    };
  }, [gameKey]);

  const join = async (
    srv: api.GameServerEntry,
    targetGameKey: string | null,
  ) => {
    if (!api.desktop || targetGameKey === null || joining) return;
    const request = ++joinRequest.current;
    setJoining(srv.address);
    setJoined(null);
    try {
      await api.gameLaunch(targetGameKey, {
        address: srv.address,
        fingerprint: srv.fingerprint,
      });
      if (request === joinRequest.current)
        setJoined({
          address: srv.address,
          text: t("Игра запускается и подключится к {name} ({address}).", {
            name: srv.name,
            address: srv.address,
          }),
          error: false,
        });
    } catch (e) {
      if (request === joinRequest.current)
        setJoined({ address: srv.address, text: String(e), error: true });
    } finally {
      if (request === joinRequest.current) setJoining(null);
    }
  };

  const addServer = () => {
    const trimmed = customAddr.trim();
    if (trimmed && !extraAddrs.includes(trimmed))
      setExtraAddrs([...extraAddrs, trimmed]);
    else void refreshServers();
    setCustomAddr("");
  };

  return (
    <section
      className="detail-card server-browser"
      aria-label={t("Браузер серверов DODGED")}
    >
      <div className="card-head">
        <h2>{t("Браузер серверов")}</h2>
        <Select
          label={t("Игра")}
          value={gameKey ?? ""}
          disabled={games.length === 0}
          placeholder={t("Нет игр в библиотеке")}
          choices={
            games.length === 0
              ? []
              : [
                  { value: "", label: t("Все игры") },
                  ...games.map((game) => ({
                    value: game.gameKey,
                    label: game.title,
                  })),
                ]
          }
          onChange={(value) => setGameKey(value || null)}
        />
      </div>
      {serverError && (
        <p className="notice bad" role="alert">
          {t("Не удалось обновить список серверов.")} {serverError}
        </p>
      )}
      {servers.length === 0 ? (
        <p className="server-empty" role="status">
          {loadingServers
            ? t("Ищем доступные серверы…")
            : serverError
              ? t("Поиск повторится автоматически.")
              : gameKey === null
                ? t("Доступных серверов пока нет. Список обновляется сам.")
                : t(
                    "Доступных серверов выбранной игры пока нет. Список обновляется сам.",
                  )}
        </p>
      ) : (
        <ul className="rows server-rows">
          {servers.map((srv) => {
            const targetGame =
              selectedGame ??
              games.find((game) => game.gameKey === srv.gameKey) ??
              null;
            return (
              <li
                key={`${srv.host}:${srv.gamePort}:${srv.queryPort}`}
                className="row"
              >
                <div className="server-name">
                  <h3>{srv.name}</h3>
                  <p>
                    {gameKey === null && targetGame && (
                      <>
                        <span>{targetGame.title}</span> ·{" "}
                      </>
                    )}
                    <code>{srv.address}</code> ·{" "}
                    <code title={srv.fingerprint}>
                      {start(srv.fingerprint, 8)}
                    </code>
                  </p>
                </div>
                <p className="server-load">
                  <span>
                    {srv.players} / {srv.maxPlayers}
                  </span>
                  <span className={srv.pingMs >= SLOW_PING ? "slow" : ""}>
                    {t("{ms} мс", { ms: srv.pingMs })}
                  </span>
                </p>
                <button
                  type="button"
                  className="accent-button small"
                  disabled={
                    !api.desktop || targetGame === null || joining !== null
                  }
                  aria-busy={joining === srv.address || undefined}
                  title={
                    targetGame
                      ? t("Запустить {title}", {
                          title: targetGame.title,
                        })
                      : t("Игры нет в библиотеке")
                  }
                  onClick={() => void join(srv, targetGame?.gameKey ?? null)}
                >
                  {joining === srv.address ? t("Запуск…") : t("Подключиться")}
                </button>
                {joined?.address === srv.address && (
                  <p
                    className={`server-result ${joined.error ? "bad" : ""}`}
                    role={joined.error ? "alert" : "status"}
                  >
                    {joined.text}
                  </p>
                )}
              </li>
            );
          })}
        </ul>
      )}
      <details>
        <summary>{t("Добавить по адресу")}</summary>
        <form
          className="field-row"
          onSubmit={(event) => {
            event.preventDefault();
            addServer();
          }}
        >
          <input
            className="mono"
            value={customAddr}
            onChange={(e) => setCustomAddr(e.target.value)}
            placeholder={t("IP:порт опроса сервера")}
            aria-label={t("IP:порт опроса сервера")}
          />
          <button
            className="secondary-button"
            disabled={!api.desktop || loadingServers}
          >
            {loadingServers ? t("Опрос…") : t("Обновить список")}
          </button>
        </form>
      </details>
    </section>
  );
}
