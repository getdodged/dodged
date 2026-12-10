import { useEffect, useRef, useState, type ReactNode } from "react";
import { usePolled } from "./actions";
import * as api from "./api";
import Address from "./Address";
import Icon from "./Icon";
import HelpTip from "./HelpTip";
import CuratorListEditor from "./CuratorListEditor";
import RecordManager, {
  CardHead,
  RecordPicker,
  Signed,
  Warnings,
} from "./RecordManager";
import Select from "./Select";
import RequirementsEditor from "./RequirementsEditor";
import Orb from "./decor/Orb";
import { day, formatBytes, gram, pluralForm } from "./format";
import { base64, shrink, type PictureKind } from "./pageImage";
import { t } from "./i18n";
import {
  cleanRequirements,
  hasRequirements,
  requirementsSummary,
  sameRequirements,
} from "./requirements";
import {
  CANONICAL_GENRES,
  genreKey,
  MAX_GENRES,
  MAX_GENRE_BYTES,
  normalizeGenreInput,
  SUGGESTED_GENRES,
} from "./categories";
import type { Game } from "./catalog";
import Price, { RecordPrice } from "./Price";
import { PRIVACY_RECOMMENDATIONS } from "./SettingsPage";
import { invalidateBalanceAfterTx, useRpc } from "./rpcCache";
import type { Preferences } from "./state";
import { useIncome } from "./useIncome";

const emptyPage: api.PublishPage = { title: "", entrypoint: "", summary: "" };

/** The keys of a new record: an empty one is the launcher's wallet. */
const emptyKeys: api.PublishKeys = {
  publisher: "",
  guardian: "",
  payout: "",
  priceUsd: "0",
  invoiceKey: "",
};

/** How often the wizard reads the record while a signed message is on its way. */
const POLL_MS = 5000;

/** «Опубликовать релиз» of «Мои изменения», waiting for the wizard to open:
 * the author's draft of the record, its sources — the working folder. */
let handed: { id: string; gameKey: string } | null = null;

/** Hands the author's draft `id` of record `gameKey` to the wizard; the
 * event `dodged-publish` opens its page. */
export function publishFromSources(id: string, gameKey: string) {
  handed = { id, gameKey };
  window.dispatchEvent(new Event("dodged-publish"));
}

/** A release as the record names it: its number and the day it was published. */
function release(current: NonNullable<api.PublishRecord["current"]>) {
  return t("релиз №{id} от {date}", {
    id: current.releaseId,
    date: day(current.activationAt),
  });
}

const noImages: api.PublishImages = { cover: null, screenshots: [] };

/** A page shows at most this many screenshots. */
const SCREENSHOTS = 8;

type UpdateSection = "info" | "images" | "requirements";

function imagesSummary(images: api.PublishImages): string {
  const parts: string[] = [];
  if (images.cover) parts.push(t("обложка"));
  if (images.header) parts.push(t("баннер"));
  if (images.hero) parts.push(t("фон страницы"));
  if (images.screenshots.length > 0) {
    parts.push(
      `${images.screenshots.length} ${pluralForm(images.screenshots.length, "скриншот", "скриншота", "скриншотов")}`,
    );
  }
  return parts.length > 0 ? parts.join(", ") : t("Не добавлены");
}

function sameImages(a: api.PublishImages, b: api.PublishImages): boolean {
  const key = (ref?: api.ObjectRef | null) =>
    ref ? `${ref.blake3}:${ref.size}` : "";
  return (
    key(a.cover) === key(b.cover) &&
    key(a.header) === key(b.header) &&
    key(a.hero) === key(b.hero) &&
    a.screenshots.length === b.screenshots.length &&
    a.screenshots.every((s, i) => key(s) === key(b.screenshots[i]))
  );
}

function sameInfo(a: api.PublishPage, b: api.PublishPage): boolean {
  const ga = a.genres ?? [];
  const gb = b.genres ?? [];
  return (
    a.title === b.title &&
    a.summary === b.summary &&
    Boolean(a.requireSeeding) === Boolean(b.requireSeeding) &&
    ga.length === gb.length &&
    ga.every((g, i) => g === gb[i])
  );
}

/** The name of a draft: its title, else its folder. */
const draftName = (d: api.PublishDraft) =>
  d.page?.title || d.folder.split(/[\\/]/).pop() || d.id;

/** A picture of the draft with its cross; it is shown once main gave it. */
function Picture({
  id,
  image,
  label,
  disabled,
  onRemove,
}: {
  id: string;
  image: api.ObjectRef;
  label: string;
  disabled: boolean;
  onRemove: () => void;
}) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    api
      .publishImageData(id, image.blake3)
      .then((data) => {
        if (active && /^data:image\/(webp|jpeg);base64,/.test(data))
          setUrl(data);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [id, image.blake3]);
  return (
    <span className="publish-picture" title={formatBytes(image.size)}>
      {url && <img src={url} alt={label} />}
      <button
        type="button"
        className="round-button small"
        aria-label={t("Убрать: {label}", { label })}
        disabled={disabled}
        onClick={onRemove}
      >
        <Icon name="close" size={14} />
      </button>
    </span>
  );
}

/**
 * The pictures of the page (design-system §7, media field): an empty place
 * with its button, a preview after the choice. The cover is a portrait 2:3 —
 * the tile of the showcase; screenshots are a row of 16:9 thumbnails ending
 * with «+»; under them the banner (920×430) and the page background
 * (3840×1240) stand in one row at one height. A chosen file is opened here, made smaller and
 * encoded anew (`pageImage.ts`); main checks the result and keeps it in the
 * draft. A refusal stands at its field.
 */
function PagePictures({
  id,
  images,
  disabled,
  onChange,
}: {
  id: string;
  images: api.PublishImages;
  disabled: boolean;
  onChange: (images: api.PublishImages) => void;
}) {
  const [working, setWorking] = useState<PictureKind | null>(null);
  const [refusal, setRefusal] = useState<{
    kind: PictureKind;
    text: string;
  } | null>(null);
  const run = async (kind: PictureKind, work: () => Promise<void>) => {
    setWorking(kind);
    setRefusal(null);
    try {
      await work();
    } catch (e) {
      setRefusal({ kind, text: e instanceof Error ? e.message : String(e) });
    } finally {
      setWorking(null);
    }
  };
  const add = (kind: PictureKind, files: File[]) =>
    run(kind, async () => {
      for (const file of files) {
        const image = await base64(await shrink(file, kind));
        onChange(await api.publishImage(id, { kind, image }));
      }
    });
  const remove = (kind: PictureKind, image: api.ObjectRef) =>
    run(kind, async () =>
      onChange(
        await api.publishImage(id, { kind: "remove", blake3: image.blake3 }),
      ),
    );
  const busy = disabled || working !== null;
  /** The button of a field: a hidden file input under its label. */
  const choose = (kind: PictureKind, text: string, place: boolean) => (
    <label
      className={place ? `publish-place ${kind}` : "secondary-button small"}
      aria-disabled={busy}
    >
      <span className={place ? "secondary-button small" : undefined}>
        {working === kind ? t("Сжимаем…") : text}
      </span>
      <input
        type="file"
        accept="image/png,image/jpeg,image/webp"
        multiple={kind === "screenshot"}
        disabled={busy}
        onChange={(e) => {
          const files = [...(e.target.files ?? [])];
          e.target.value = "";
          if (files.length) void add(kind, files);
        }}
      />
    </label>
  );
  const refused = (kind: PictureKind) =>
    refusal?.kind === kind && (
      <p className="field-note bad" role="alert">
        {refusal.text}
      </p>
    );
  /** One picture of its own place: cover, banner or page background. */
  const single = (
    kind: "cover" | "header" | "hero",
    title: string,
    label: string,
    note: string,
  ) => {
    const image = images[kind] ?? null;
    return (
      <div className={`field ${kind}`} role="group" aria-label={title}>
        {title}
        {image ? (
          <div className={`publish-single ${kind}`}>
            <Picture
              id={id}
              image={image}
              label={label}
              disabled={busy}
              onRemove={() => void remove(kind, image)}
            />
            {choose(kind, t("Заменить…"), false)}
          </div>
        ) : (
          choose(kind, t("Выбрать…"), true)
        )}
        <span className="field-note">{note}</span>
        {refused(kind)}
      </div>
    );
  };
  const shots = images.screenshots;
  return (
    <div className="publish-media">
      {single(
        "cover",
        t("Обложка"),
        t("обложка"),
        t("Портрет 2:3, как обложка библиотеки Steam (600×900)."),
      )}
      <div
        className="field"
        role="group"
        aria-label={t("Скриншоты (до {n})", { n: SCREENSHOTS })}
      >
        {t("Скриншоты (до {n})", { n: SCREENSHOTS })}
        <div className="publish-shots">
          {shots.map((image, i) => (
            <Picture
              key={image.blake3}
              id={id}
              image={image}
              label={t("скриншот {n}", { n: i + 1 })}
              disabled={busy}
              onRemove={() => void remove("screenshot", image)}
            />
          ))}
          {shots.length < SCREENSHOTS &&
            choose("screenshot", t("Добавить…"), true)}
        </div>
        <span className="field-note">{t("16:9, до 1920 точек.")}</span>
        {refused("screenshot")}
      </div>
      <div className="publish-media-wide">
        {single(
          "header",
          t("Баннер"),
          t("баннер"),
          t("920×430, как Header Capsule Steam: баннер на Главной."),
        )}
        {single(
          "hero",
          t("Фон страницы"),
          t("фон страницы"),
          t("3840×1240, как Library Hero Steam: шапка страницы игры."),
        )}
      </div>
    </div>
  );
}

/**
 * What the packing gave: three small metrics — files, size, compressed — and
 * the rest in «Подробности упаковки».
 */
function PackFacts({
  facts,
}: {
  facts: NonNullable<api.PublishDraft["packed"]>;
}) {
  const details = [
    t("Паков: {n}", { n: facts.packs }),
    t("Сетевых объектов: {n}", { n: facts.objects }),
    t("Самый длинный путь: {n} байт", { n: facts.longestPath }),
    t("content.json: {n} байт", { n: facts.contentSize }),
    facts.stored
      ? t("Сжато: {from} → {to}.", {
          from: formatBytes(facts.bytes),
          to: formatBytes(facts.stored),
        })
      : null,
    facts.reused
      ? t("Блоков сжато заново: {fresh}, взято из прежней упаковки: {kept}.", {
          fresh: facts.compressed ?? 0,
          kept: facts.reused,
        })
      : null,
    facts.writtenPacks != null &&
    facts.packs > 0 &&
    facts.writtenPacks < facts.packs
      ? facts.writtenPacks === 0
        ? t("Все паки уже есть в прежнем релизе — повторная запись не понадобилась.")
        : t("Новых паков: {fresh} из {total} — неизменённые файлы взяты из прежнего релиза.", {
            fresh: facts.writtenPacks,
            total: facts.packs,
          })
      : null,
    facts.sourceFiles != null
      ? t("Исходники: {n} файлов, {size}.", {
          n: facts.sourceFiles,
          size: formatBytes(facts.sourceBytes ?? 0),
        })
      : null,
    facts.binaryFiles
      ? t("Двоичные файлы не вошли: {n}, {size}.", {
          n: facts.binaryFiles,
          size: formatBytes(facts.binaryBytes ?? 0),
        })
      : null,
  ].filter((line): line is string => line !== null);
  return (
    <div className="publish-packed">
      <div className="metrics" aria-label={t("Упаковано")}>
        <div className="metric small">
          <strong>{facts.files}</strong>
          <span>{pluralForm(facts.files, "файл", "файла", "файлов")}</span>
        </div>
        <div className="metric small">
          <strong>{formatBytes(facts.bytes)}</strong>
          <span>{t("размер")}</span>
        </div>
        {facts.stored ? (
          <div className="metric small">
            <strong>{formatBytes(facts.stored)}</strong>
            <span>{t("сжато")}</span>
          </div>
        ) : null}
      </div>
      <details>
        <summary>{t("Подробности упаковки")}</summary>
        <ul className="publish-details">
          {details.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      </details>
    </div>
  );
}

/** The bar of what the wizard does now, on the place of the result. */
function Progress({ text }: { text: string }) {
  return (
    <div className="publish-progress">
      <div className="progress-track" role="progressbar" aria-valuetext={text}>
        <div className="indeterminate" />
      </div>
      <p role="status">{text}</p>
    </div>
  );
}

/** Which card an action belongs to: its bar, result and error stand there. */
type Place = "drafts" | "game" | "release";

/**
 * The publisher wizard (policy §8): for the launcher's own wallet, one button
 * «Опубликовать игру» packs the folder once, sends `Register`, waits for the
 * record in TON, seeds the release and sends `Publish` automatically. For an
 * external publisher wallet, two link/QR signatures keep the 2-step flow.
 */
export default function PublishWizard({
  address,
  games = [],
  preferences,
  sharing,
  onEnableSharing,
  onCuratorPublished,
}: {
  address?: string;
  games?: Game[];
  preferences?: Preferences;
  sharing?: boolean;
  onEnableSharing?: () => void;
  onCuratorPublished?: () => void;
}) {
  const income = useIncome(address);
  const [collectionVersion, setCollectionVersion] = useState(0);
  const vipTotal = income?.vip ? BigInt(income.vip.total) : 0n;
  const salesTotal = income ? BigInt(income.sales.total) : 0n;
  const curatorTotal = income ? BigInt(income.curator.total) : 0n;
  const authorPayouts = (income?.payouts ?? [])
    .filter(
      (p) => p.group === "vip" || p.group === "sales" || p.group === "curator",
    )
    .slice(0, 20);
  const [drafts, setDrafts] = useState<api.PublishDraft[]>([]);
  const [draft, setDraft] = useState<api.PublishDraft | null>(null);
  const [page, setPage] = useState<api.PublishPage>(emptyPage);
  const [genreInput, setGenreInput] = useState("");
  const [updateMode, setUpdateMode] = useState<"keep" | "edit">("keep");
  const [openSection, setOpenSection] = useState<UpdateSection | null>(null);
  const [keys, setKeys] = useState<api.PublishKeys>(emptyKeys);
  const [signed, setSigned] = useState<{
    step: "register" | "publish";
    result: api.PublishSigned;
  } | null>(null);
  /** What the wizard is doing now, as the bar of progress says it. */
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** The card of the last action. */
  const [place, setPlace] = useState<Place>("drafts");
  /** «Мои записи», read again when the open draft or curator collection gets a record. */
  const [mine, setMine] = useState<api.PublishOwnRecord[]>([]);
  const [recordsVersion, setRecordsVersion] = useState(0);
  /** What a new record keeps, nanoGRAM, as its native window names it. */
  const rent =
    useRpc("publish:rent", api.publishRent, { ttl: 10 * 60_000 }).value ?? null;
  useEffect(() => {
    api
      .publishDrafts()
      // A curator's list has its own block below.
      .then((all) => setDrafts(all.filter((d) => !d.list)))
      .catch(() => setDrafts([]));
  }, []);
  const bound = draft?.gameKey;
  useEffect(() => {
    api
      .publishRecords()
      .then(setMine)
      .catch(() => setMine([]));
  }, [bound, recordsVersion]);

  /** A new state of a draft; the form is not touched. */
  const refresh = (next: api.PublishDraft) => {
    setDraft((current) => (current?.id === next.id ? next : current));
    setDrafts((all) => [next, ...all.filter((d) => d.id !== next.id)]);
  };

  /** The pictures of a draft changed; nothing else of it did. */
  const pictured = (id: string, images: api.PublishImages) => {
    const next = (d: api.PublishDraft) => (d.id === id ? { ...d, images } : d);
    setDraft((current) => current && next(current));
    setDrafts((all) => all.map(next));
  };

  /** Draft id whose `Register` was sent by own wallet and should auto-publish once bound. */
  const autoRelease = useRef<string | null>(null);
  /** Opens a draft: the EXE the main process chose is put in, the others are offered. */
  const open = (next: api.PublishDraft) => {
    autoRelease.current = null;
    setDraft(next);
    setDrafts((all) => [next, ...all.filter((d) => d.id !== next.id)]);
    setPage(next.page ?? { ...emptyPage, entrypoint: next.chosen ?? "" });
    setGenreInput("");
    setUpdateMode(next.gameKey && next.previous && !next.launcher ? "keep" : "edit");
    setOpenSection(null);
    setKeys(emptyKeys);
    setSigned(null);
  };

  const run = async (
    where: Place,
    label: string,
    work: () => Promise<void>,
  ) => {
    setPlace(where);
    setBusy(label);
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  };

  const choose = () =>
    run("drafts", t("Выбираем папку…"), async () => {
      const chosen = await api.publishChoose();
      if (chosen) open(chosen);
    });

  /** The sources of the open draft: a folder from the dialog, or none. */
  const source = (id: string, clear: boolean) =>
    run("game", t("Выбираем папку исходников…"), async () => {
      const next = await api.publishSource(id, clear);
      if (next) refresh(next);
    });

  /** A kept draft; its record is read from TON at once. */
  const reopen = (kept: api.PublishDraft) => {
    open(kept);
    if (kept.gameKey)
      void run("release", t("Читаем запись в TON…"), async () => {
        const next = await api.publishBind(kept.id, null);
        refresh(next);
        if (next.previous && !next.launcher) {
          setUpdateMode("keep");
          setOpenSection(null);
        }
      });
  };

  // A draft handed from «Мои изменения» opens with the working folder as
  // its sources.
  useEffect(() => {
    const asked = handed;
    handed = null;
    if (!asked) return;
    api.publishSource(asked.id, false, asked.gameKey).then(
      (kept) => kept && reopen(kept),
      (e) => {
        setPlace("drafts");
        setError(String(e));
      },
    );
  }, []);

  const forget = (gone: api.PublishDraft) =>
    run("drafts", t("Забываем черновик…"), async () => {
      await api.publishForget(gone.id);
      setDrafts((all) => all.filter((d) => d.id !== gone.id));
      setDraft(null);
    });

  /** `Register` (and auto-`Publish` once bound when signing with own wallet). */
  const create = (draft: api.PublishDraft) =>
    run("game", t("Упаковываем папку игры…"), async () => {
      setSigned(null);
      autoRelease.current = null;
      refresh(await api.publishPack(draft.id, page));
      setBusy(t("Создаём запись: подпись…"));
      const own = !keys.publisher || keys.publisher === draft.wallet;
      try {
        const result = await api.publishRegister(
          draft.id,
          keys,
          own ? "wallet" : "link",
        );
        setSigned({ step: "register", result });
        if (result.sent) invalidateBalanceAfterTx();
        if (own && result.sent) autoRelease.current = draft.id;
      } finally {
        // The draft keeps a prepared `Register` whatever came of the signature.
        const all = await api.publishDrafts().catch(() => []);
        const kept = all.find((d) => d.id === draft.id);
        if (kept) refresh(kept);
      }
    });

  /**
   * The folder gets a record that exists already — a moved folder, a new
   * build folder, or a record of another computer: bind first so main
   * pre-fills page fields, requirements and images from the previous release
   * when the draft is still blank.
   */
  const bind = (draft: api.PublishDraft, address: string) =>
    run("game", t("Читаем запись в TON…"), async () => {
      setSigned(null);
      const boundDraft = await api.publishBind(draft.id, address);
      refresh(boundDraft);
      if (boundDraft.page) {
        setPage(boundDraft.page);
      }
      if (boundDraft.previous && !boundDraft.launcher) {
        setUpdateMode("keep");
        setOpenSection(null);
      }
    });

  /** Restores the selected slice (`all`, `info`, `images`, `requirements`) from the previous release. */
  const reusePrevious = (
    currentDraft: api.PublishDraft,
    scope: api.PublishReuseScope,
  ) =>
    run("game", t("Подставляем данные прошлого релиза…"), async () => {
      const next = await api.publishReusePrevious(currentDraft.id, scope);
      refresh(next);
      if (next.page) {
        setPage(next.page);
      }
      if (scope === "all") {
        setUpdateMode("keep");
        setOpenSection(null);
      }
    });

  /** Sends `Publish` for an already-packed & bound draft (no re-packing). */
  const releaseOnly = (boundDraft: api.PublishDraft) =>
    run("release", t("Раздаём релиз и публикуем…"), async () => {
      setSigned(null);
      const result = await api.publishRelease(
        boundDraft.id,
        boundDraft.record?.mine === false ? "link" : "wallet",
      );
      setSigned({ step: "publish", result });
      if (result.sent) invalidateBalanceAfterTx();
      if (result.sent && !boundDraft.launcher) {
        await preferences?.refresh();
        setCollectionVersion((n) => n + 1);
      }
    });

  /** `Publish` of the folder as it is now: packed, seeded, then signed. */
  const publish = (draft: api.PublishDraft) =>
    run("release", t("Упаковываем папку игры…"), async () => {
      setSigned(null);
      const packed = await api.publishPack(draft.id, page);
      refresh(packed);
      setBusy(t("Раздаём релиз и публикуем…"));
      const result = await api.publishRelease(
        draft.id,
        packed.record?.mine ? "wallet" : "link",
      );
      setSigned({ step: "publish", result });
      if (result.sent) invalidateBalanceAfterTx();
      if (result.sent && !draft.launcher) {
        await preferences?.refresh();
        setCollectionVersion((n) => n + 1);
      }
    });

  // The wizard reads the record by itself while a signed message is on its
  // way: the new record after `Register` (chaining into `Publish` for own
  // wallet without re-packing), and the new release after `Publish`.
  const awaitedPlace: Place | null =
    !draft || busy !== null
      ? null
      : draft.registering && !draft.gameKey
        ? "game"
        : signed?.step === "publish" && !draft.published
          ? "release"
          : null;
  const awaited =
    awaitedPlace === "game"
      ? t("Ждём новую запись в TON…")
      : awaitedPlace === "release"
        ? t("Ждём новый релиз в записи TON…")
        : null;
  const id = draft?.id;
  usePolled(
    async (reads) => {
      // «Ещё не появилась» is no error while the wizard waits: it reads again.
      if (awaited && id && reads > 0) {
        const next = await api.publishBind(id, null);
        refresh(next);
        if (next.gameKey && !next.published && autoRelease.current === next.id) {
          autoRelease.current = null;
          void releaseOnly(next);
        }
      }
    },
    POLL_MS,
    { while: () => Boolean(awaited && id), deps: [awaited, id] },
  );

  const record = draft?.record ?? null;
  const facts = draft?.packed ?? null;
  const prev = draft && !draft.launcher ? (draft.previous ?? null) : null;
  const hasPrevious = Boolean(draft?.gameKey && prev);
  const currentImages = draft?.images ?? noImages;
  const infoChanged = Boolean(prev && !sameInfo(page, prev.page));
  const imagesChanged = Boolean(prev && !sameImages(currentImages, prev.images));
  const reqChanged = Boolean(
    prev && !sameRequirements(page.requirements, prev.page.requirements),
  );
  const anyChanged = infoChanged || imagesChanged || reqChanged;
  const editSection = (section: UpdateSection) => {
    setOpenSection(section);
    setUpdateMode("edit");
  };
  const setRequirements = (next: api.SystemRequirements | undefined) => {
    const { requirements: _, ...rest } = page;
    setPage(next ? { ...rest, requirements: next } : rest);
  };
  const filled = Boolean(page.title && (page.entrypoint || draft?.dataOnly));
  const ready = busy === null && filled;
  /** The bar, the result and the error of the card `where`, above its buttons. */
  const outcome = (where: Place) => {
    const step =
      where === "game" ? "register" : where === "release" ? "publish" : null;
    const bar =
      busy !== null
        ? place === where
          ? busy
          : null
        : awaitedPlace === where
          ? awaited
          : null;
    return (
      <>
        {bar && <Progress text={bar} />}
        {signed?.step === step && (
          <Signed
            signed={signed.result}
            caption={
              step === "register"
                ? t(
                    "Подпишите создание записи кошельком на другом устройстве: новую запись мастер найдёт сам.",
                  )
                : t(
                    "Подпишите публикацию кошельком издателя: новый релиз мастер увидит сам.",
                  )
            }
          />
        )}
        {error && place === where && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )}
      </>
    );
  };
  /** The main button of a step, or silver while it cannot be pressed. */
  const main = (text: string, onClick: () => void, gel: boolean): ReactNode => (
    <div className="actions">
      {!filled && busy === null && (
        <span className="field-note">{t("Заполните название и EXE.")}</span>
      )}
      <button
        className={gel && ready ? "primary-button" : "secondary-button"}
        disabled={!ready}
        onClick={onClick}
      >
        {text}
      </button>
    </div>
  );

  const pickDraft = drafts.length > 0 && (
    <ul className="publish-options">
      {drafts.map((d) => (
        <li key={d.id}>
          <button
            type="button"
            className="publish-option"
            aria-pressed={draft?.id === d.id}
            disabled={busy !== null}
            onClick={() => reopen(d)}
          >
            <span>
              <strong>{draftName(d)}</strong> <code>{d.folder}</code>
            </span>
            {draft?.id === d.id && <Icon name="check" size={16} />}
          </button>
        </li>
      ))}
    </ul>
  );

  return (
    <>
      <div className="page-head">
        <div className="page-title">
          <h1>{t("Публикация")}</h1>
        </div>
      </div>
      <div className="page-column publish-wizard">
        {drafts.length === 0 && !draft ? (
          <section className="empty-state" aria-label={t("Черновики")}>
            <Orb size={64} />
            <h2>{t("Здесь появятся ваши игры")}</h2>
            <p>
              {t(
                "Выберите папку собранной игры: мастер упакует её, создаст запись в TON и опубликует релиз. Файлы игры он не меняет.",
              )}
            </p>
            <button
              className="primary-button"
              disabled={busy !== null}
              onClick={() => void choose()}
            >
              {t("Выбрать папку игры")}
            </button>
            {outcome("drafts")}
          </section>
        ) : (
          <section className="detail-card" aria-label={t("Черновики")}>
            <CardHead
              step={1}
              title={t("Черновики")}
              action={
                <button
                  className={
                    draft ? "secondary-button small" : "primary-button small"
                  }
                  disabled={busy !== null}
                  onClick={() => void choose()}
                >
                  {t("Выбрать папку игры")}
                </button>
              }
            />
            {pickDraft}
            {outcome("drafts")}
          </section>
        )}

        {draft && (
          <>
            <section className="detail-card" aria-label={t("Игра")}>
              <CardHead
                step={2}
                title={t("Игра")}
                chip={
                  draft.gameKey
                    ? { text: t("запись есть"), tone: "good" }
                    : { text: t("новая запись") }
                }
                action={
                  <button
                    className="text-button"
                    disabled={busy !== null}
                    onClick={() => void forget(draft)}
                  >
                    {t("Забыть черновик")}
                  </button>
                }
              />
              <div className="publish-folder">
                <code>{draft.folder}</code>
                {draft.found && <p className="field-note">{draft.found}</p>}
              </div>
              {(() => {
                const exeField = draft.dataOnly ? (
                  <div className="field">
                    {t("EXE игры")}
                    <span className="field-note">
                      {t("Пакет файлов (deps/1): запускаемый EXE не нужен.")}
                    </span>
                  </div>
                ) : draft.executables.length > 0 ? (
                  <div className="field">
                    {t("EXE игры")}
                    <Select
                      label={t("EXE игры")}
                      value={page.entrypoint}
                      placeholder={t("выберите EXE")}
                      choices={draft.executables.map((exe) => ({
                        value: exe,
                        label: exe,
                      }))}
                      onChange={(entrypoint) =>
                        setPage({ ...page, entrypoint })
                      }
                    />
                  </div>
                ) : (
                  <label className="field">
                    {t("EXE игры")}
                    <input
                      className="mono"
                      value={page.entrypoint}
                      placeholder="bin/Game.exe"
                      onChange={(e) =>
                        setPage({ ...page, entrypoint: e.target.value })
                      }
                    />
                    <span className="field-note">
                      {t(
                        "В этой папке нет EXE. Выберите папку собранной игры или впишите путь к EXE внутри папки.",
                      )}
                    </span>
                  </label>
                );

                const infoFields = (
                  <div className="publish-grid">
                    <label className="field">
                      {t("Название")}
                      <input
                        value={page.title}
                        maxLength={128}
                        onChange={(e) =>
                          setPage({ ...page, title: e.target.value })
                        }
                      />
                    </label>
                    {exeField}
                    {!draft.gameKey && (
                      <label className="field">
                        {t("Цена, $")}
                        <input
                          className="publish-amount"
                          inputMode="decimal"
                          value={keys.priceUsd}
                          placeholder="0"
                          onChange={(e) =>
                            setKeys({
                              ...keys,
                              priceUsd: e.target.value.trim(),
                            })
                          }
                        />
                        <span className="field-note">
                          {t("0 — бесплатно; сменить можно потом.")}
                        </span>
                      </label>
                    )}
                    <label className="field publish-wide">
                      {t("Описание")}
                      <textarea
                        rows={3}
                        value={page.summary}
                        onChange={(e) =>
                          setPage({ ...page, summary: e.target.value })
                        }
                      />
                    </label>
                    <div
                      className="field publish-wide"
                      role="group"
                      aria-label={t("Жанры")}
                    >
                      {t("Жанры")}
                      <div className="field-row">
                        <input
                          list="publish-genres-list"
                          value={genreInput}
                          maxLength={MAX_GENRE_BYTES}
                          placeholder={t("Например: Экшен, Port, Recomp")}
                          disabled={(page.genres?.length ?? 0) >= MAX_GENRES}
                          onChange={(e) => setGenreInput(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key !== "Enter") return;
                            e.preventDefault();
                            const items = genreInput
                              .split(",")
                              .map(normalizeGenreInput)
                              .filter((s): s is string => s !== null);
                            if (!items.length) return;
                            const current = [...(page.genres ?? [])];
                            for (const item of items) {
                              if (current.length >= MAX_GENRES) break;
                              if (
                                !current.some(
                                  (g) => genreKey(g) === genreKey(item),
                                )
                              ) {
                                current.push(item);
                              }
                            }
                            const { genres: _, ...rest } = page;
                            setPage(
                              current.length
                                ? { ...rest, genres: current }
                                : rest,
                            );
                            setGenreInput("");
                          }}
                        />
                        <datalist id="publish-genres-list">
                          {CANONICAL_GENRES.map((g) => (
                            <option key={g.label} value={t(g.label)} />
                          ))}
                        </datalist>
                        <button
                          type="button"
                          className="secondary-button"
                          disabled={
                            !genreInput.trim() ||
                            (page.genres?.length ?? 0) >= MAX_GENRES
                          }
                          onClick={() => {
                            const items = genreInput
                              .split(",")
                              .map(normalizeGenreInput)
                              .filter((s): s is string => s !== null);
                            if (!items.length) return;
                            const current = [...(page.genres ?? [])];
                            for (const item of items) {
                              if (current.length >= MAX_GENRES) break;
                              if (
                                !current.some(
                                  (g) => genreKey(g) === genreKey(item),
                                )
                              ) {
                                current.push(item);
                              }
                            }
                            const { genres: _, ...rest } = page;
                            setPage(
                              current.length
                                ? { ...rest, genres: current }
                                : rest,
                            );
                            setGenreInput("");
                          }}
                        >
                          {t("Добавить")}
                        </button>
                      </div>
                      <div className="publish-categories">
                        {(page.genres ?? [])
                          .filter(
                            (g) =>
                              !SUGGESTED_GENRES.some(
                                (s) => genreKey(s) === genreKey(g),
                              ),
                          )
                          .map((label) => (
                            <button
                              key={label}
                              type="button"
                              className="secondary-button small"
                              aria-pressed={true}
                              onClick={() => {
                                const next = (page.genres ?? []).filter(
                                  (g) => genreKey(g) !== genreKey(label),
                                );
                                const { genres: _, ...rest } = page;
                                setPage(
                                  next.length
                                    ? { ...rest, genres: next }
                                    : rest,
                                );
                              }}
                            >
                              <Icon name="check" size={14} />
                              {t(label)}
                            </button>
                          ))}
                        {SUGGESTED_GENRES.map((label) => {
                          const chosen =
                            page.genres?.some(
                              (g) => genreKey(g) === genreKey(label),
                            ) ?? false;
                          return (
                            <button
                              key={label}
                              type="button"
                              className="secondary-button small"
                              aria-pressed={chosen}
                              disabled={
                                !chosen &&
                                (page.genres?.length ?? 0) >= MAX_GENRES
                              }
                              onClick={() => {
                                const next = chosen
                                  ? (page.genres ?? []).filter(
                                      (g) => genreKey(g) !== genreKey(label),
                                    )
                                  : [...(page.genres ?? []), label];
                                const { genres: _, ...rest } = page;
                                setPage(
                                  next.length
                                    ? { ...rest, genres: next }
                                    : rest,
                                );
                              }}
                            >
                              {chosen && <Icon name="check" size={14} />}
                              {t(label)}
                            </button>
                          );
                        })}
                      </div>
                      <span className="field-note">
                        {t(
                          "Пишите любые жанры и теги — на Главной автоматически появляются самые популярные (до 8 штук).",
                        )}
                      </span>
                    </div>
                    {!draft.launcher && (
                      <div className="field publish-wide publish-toggle-field">
                        <div className="publish-toggle-row">
                          <button
                            type="button"
                            className="switch-button"
                            role="switch"
                            aria-checked={Boolean(page.requireSeeding)}
                            aria-label={t("Обязательная раздача")}
                            onClick={() => {
                              const { requireSeeding: current, ...rest } = page;
                              setPage(
                                current
                                  ? rest
                                  : { ...rest, requireSeeding: true },
                              );
                            }}
                          >
                            <i className="switch-track" />
                          </button>
                          <span>{t("Обязательная раздача")}</span>
                          <HelpTip
                            id="require-seeding"
                            title={t("Обязательная раздача")}
                            text={t(
                              "Если включить, игроки смогут скачать и запускать игру только при включённой раздаче — это помогает поддерживать скорость загрузки без серверов.",
                            )}
                          />
                        </div>
                        <span className="field-note">
                          {t(
                            "Для скачивания и запуска нужна включённая раздача. При скачивании раздача включится сама.",
                          )}
                        </span>
                      </div>
                    )}
                  </div>
                );

                const picturesField = (
                  <PagePictures
                    key={draft.id}
                    id={draft.id}
                    images={currentImages}
                    disabled={busy !== null}
                    onChange={(images) => pictured(draft.id, images)}
                  />
                );

                const requirementsField = !draft.launcher && !draft.dataOnly && (
                  <RequirementsEditor
                    value={page.requirements}
                    folderBytes={draft.folderBytes ?? facts?.bytes ?? null}
                    disabled={busy !== null}
                    onChange={setRequirements}
                  />
                );

                if (hasPrevious && prev) {
                  const prevLabel = prev.releaseId
                    ? t("Использовать из релиза №{id}", { id: prev.releaseId })
                    : t("Использовать предыдущие");
                  return (
                    <>
                      <div className="publish-update-bar">
                        <div
                          className="tabs"
                          role="tablist"
                          aria-label={t("Данные страницы при обновлении")}
                        >
                          <button
                            type="button"
                            role="tab"
                            aria-selected={updateMode === "keep"}
                            className={
                              updateMode === "keep" ? "current" : undefined
                            }
                            onClick={() => setUpdateMode("keep")}
                          >
                            {t("Как в прошлом релизе")}
                          </button>
                          <button
                            type="button"
                            role="tab"
                            aria-selected={updateMode === "edit"}
                            className={
                              updateMode === "edit" ? "current" : undefined
                            }
                            onClick={() => setUpdateMode("edit")}
                          >
                            {t("Изменить выборочно")}
                          </button>
                        </div>
                        {anyChanged && (
                          <button
                            type="button"
                            className="secondary-button small"
                            disabled={busy !== null}
                            onClick={() => void reusePrevious(draft, "all")}
                          >
                            {prevLabel}
                          </button>
                        )}
                      </div>

                      {updateMode === "keep" ? (
                        <>
                          {!draft.dataOnly && !page.entrypoint && (
                            <div className="publish-grid">{exeField}</div>
                          )}
                          <dl className="rows publish-summary">
                            <div className="row">
                              <dt>{t("Страница")}</dt>
                              <dd>
                                <span className="publish-summary-text">
                                  {page.title || t("Без названия")}
                                  {page.genres?.length
                                    ? ` · ${page.genres.join(", ")}`
                                    : ""}
                                  {infoChanged && (
                                    <>
                                      {" "}
                                      <span className="chip warn">
                                        {t("изменено")}
                                      </span>
                                    </>
                                  )}
                                </span>
                                <button
                                  type="button"
                                  className="text-button"
                                  disabled={busy !== null}
                                  onClick={() => editSection("info")}
                                >
                                  {t("Изменить")}
                                </button>
                              </dd>
                            </div>
                            <div className="row">
                              <dt>{t("Картинки")}</dt>
                              <dd>
                                <span className="publish-summary-text">
                                  {imagesSummary(currentImages)}
                                  {imagesChanged && (
                                    <>
                                      {" "}
                                      <span className="chip warn">
                                        {t("изменено")}
                                      </span>
                                    </>
                                  )}
                                </span>
                                <button
                                  type="button"
                                  className="text-button"
                                  disabled={busy !== null}
                                  onClick={() => editSection("images")}
                                >
                                  {t("Изменить")}
                                </button>
                              </dd>
                            </div>
                            {!draft.dataOnly && (
                              <div className="row">
                                <dt>{t("Системные требования")}</dt>
                                <dd>
                                  <span className="publish-summary-text">
                                    {requirementsSummary(page.requirements)}
                                    {reqChanged && (
                                      <>
                                        {" "}
                                        <span className="chip warn">
                                          {t("изменено")}
                                        </span>
                                      </>
                                    )}
                                  </span>
                                  <button
                                    type="button"
                                    className="text-button"
                                    disabled={busy !== null}
                                    onClick={() => editSection("requirements")}
                                  >
                                    {t("Изменить")}
                                  </button>
                                </dd>
                              </div>
                            )}
                          </dl>
                        </>
                      ) : (
                        <div className="publish-sections">
                          <details
                            key={`${draft.id}:info:${openSection === "info"}`}
                            open={openSection === "info"}
                          >
                            <summary>
                              {t("Название, описание и жанры")}
                              {infoChanged && (
                                <span className="chip warn">
                                  {t("изменено")}
                                </span>
                              )}
                            </summary>
                            {infoChanged && (
                              <div className="actions">
                                <button
                                  type="button"
                                  className="text-button"
                                  disabled={busy !== null}
                                  onClick={() =>
                                    void reusePrevious(draft, "info")
                                  }
                                >
                                  {t("Вернуть из прошлого релиза")}
                                </button>
                              </div>
                            )}
                            {infoFields}
                          </details>

                          <details
                            key={`${draft.id}:images:${openSection === "images"}`}
                            open={openSection === "images"}
                          >
                            <summary>
                              {t("Картинки страницы")}
                              {imagesChanged && (
                                <span className="chip warn">
                                  {t("изменено")}
                                </span>
                              )}
                            </summary>
                            {imagesChanged && prev.canCopyImages && (
                              <div className="actions">
                                <button
                                  type="button"
                                  className="text-button"
                                  disabled={busy !== null}
                                  onClick={() =>
                                    void reusePrevious(draft, "images")
                                  }
                                >
                                  {t("Вернуть из прошлого релиза")}
                                </button>
                              </div>
                            )}
                            {picturesField}
                          </details>

                          {requirementsField && (
                            <details
                              key={`${draft.id}:req:${openSection === "requirements"}`}
                              open={openSection === "requirements"}
                            >
                              <summary>
                                {t("Системные требования")}
                                {reqChanged && (
                                  <span className="chip warn">
                                    {t("изменено")}
                                  </span>
                                )}
                              </summary>
                              {reqChanged && (
                                <div className="actions">
                                  <button
                                    type="button"
                                    className="text-button"
                                    disabled={busy !== null}
                                    onClick={() =>
                                      setRequirements(
                                        cleanRequirements(
                                          prev.page.requirements,
                                        ),
                                      )
                                    }
                                  >
                                    {t("Вернуть из прошлого релиза")}
                                  </button>
                                </div>
                              )}
                              {requirementsField}
                            </details>
                          )}
                        </div>
                      )}
                    </>
                  );
                }

                return (
                  <>
                    {infoFields}
                    {picturesField}
                    {requirementsField && (
                      <details>
                        <summary>
                          {t("Системные требования")}
                          {hasRequirements(page.requirements) && (
                            <span className="chip good">{t("указаны")}</span>
                          )}
                        </summary>
                        {requirementsField}
                      </details>
                    )}
                  </>
                );
              })()}
              <div className="field" role="group" aria-label={t("Исходники")}>
                {t("Исходники")}
                <div className="field-row publish-source">
                  {draft.source ? (
                    <>
                      <code>{draft.source}</code>
                      <button
                        type="button"
                        className="text-button"
                        disabled={!!busy}
                        onClick={() => source(draft.id, true)}
                      >
                        {t("Без исходников")}
                      </button>
                      <button
                        type="button"
                        className="secondary-button"
                        disabled={!!busy}
                        onClick={() => source(draft.id, false)}
                      >
                        {t("Другая папка…")}
                      </button>
                    </>
                  ) : (
                    <>
                      <span className="field-note">
                        {t("Не обязательно: текст кода для страницы игры.")}
                      </span>
                      <button
                        type="button"
                        className="secondary-button"
                        disabled={!!busy}
                        onClick={() => source(draft.id, false)}
                      >
                        {t("Открыть исходники…")}
                      </button>
                    </>
                  )}
                </div>
                {draft.source && !draft.launcher && (
                  <span className="field-note">
                    {t(
                      "В исходники идут текстовые файлы папки, кроме путей из её .gitignore; текстуры, модели, звук и другие двоичные файлы не публикуются.",
                    )}
                  </span>
                )}
              </div>
              {!draft.gameKey && (
                <>
                  {draft.wallet && (
                    <dl className="rows">
                      <div className="row">
                        <dt>{t("Ключи записи")}</dt>
                        <dd>
                          {t("кошелёк этого лаунчера")}{" "}
                          <Address
                            value={draft.wallet}
                            what={t("адрес кошелька лаунчера")}
                            kind="address"
                          />
                        </dd>
                      </div>
                    </dl>
                  )}
                  <details>
                    <summary>{t("Другие кошельки")}</summary>
                    <div className="publish-keys">
                      {(
                        [
                          [
                            "publisher",
                            t("Издатель"),
                            t("Публикует релизы и меняет цену."),
                          ],
                          [
                            "guardian",
                            t("Запасной кошелёк"),
                            t(
                              "Если ключ издателя украдут: заморозит запись и назначит нового издателя.",
                            ),
                          ],
                          [
                            "payout",
                            t("Адрес выплат"),
                            t("Сюда приходят деньги за покупки."),
                          ],
                        ] as const
                      ).map(([field, label, hint]) => (
                        <label key={field} className="field">
                          {label}
                          <input
                            className="mono"
                            value={keys[field]}
                            placeholder={t("кошелёк этого лаунчера")}
                            onChange={(e) =>
                              setKeys({
                                ...keys,
                                [field]: e.target.value.trim(),
                              })
                            }
                          />
                          <span className="field-note">{hint}</span>
                        </label>
                      ))}
                    </div>
                  </details>
                  <details>
                    <summary>{t("У этой игры уже есть запись")}</summary>
                    <p className="field-note">
                      {t(
                        "Выберите запись — данные страницы, картинки и системные требования подставятся из прошлого релиза.",
                      )}
                    </p>
                    <RecordPicker
                      records={mine.filter((r) => r.kind !== "curatorList")}
                      disabled={busy !== null}
                      action={t("Привязать к записи")}
                      onPick={(address) => void bind(draft, address)}
                    />
                  </details>
                  <Warnings
                    items={[
                      // The signature's own warning says the same once
                      // the creation is signed.
                      ...(keys.guardian || signed?.step === "register"
                        ? []
                        : [
                            t(
                              "Запасной кошелёк на этом же компьютере не поможет, если компьютер взломают: лучше взять кошелёк с другого устройства.",
                            ),
                          ]),
                      ...(draft.registering
                        ? [
                            t(
                              "Создание записи уже начато: если сообщение отправлено, мастер сам найдёт запись в TON и второй раз платить не придётся.",
                            ),
                          ]
                        : []),
                    ]}
                  />
                </>
              )}
              {facts && <PackFacts facts={facts} />}
              <details>
                <summary>{t("Рекомендации по приватности")}</summary>
                <ul className="rows">
                  {PRIVACY_RECOMMENDATIONS.map((item) => (
                    <li className="row" key={item.title}>
                      <div>
                        <h3>{t(item.title)}</h3>
                        <p>{t(item.note)}</p>
                      </div>
                    </li>
                  ))}
                </ul>
              </details>
              {outcome("game")}
              {!draft.gameKey &&
                main(
                  !keys.publisher || keys.publisher === draft.wallet
                    ? rent
                      ? t("Опубликовать игру (аренда на год {rent} GRAM)", {
                          rent: gram(rent),
                        })
                      : t("Опубликовать игру")
                    : rent
                      ? t("Создать запись (аренда на год {rent} GRAM)", {
                          rent: gram(rent),
                        })
                      : t("Создать запись"),
                  () => void create(draft),
                  !draft.registering,
                )}
            </section>

            {draft.gameKey && (
              <section className="detail-card" aria-label={t("Запись и релиз")}>
                <CardHead
                  step={3}
                  title={t("Запись и релиз")}
                  chip={
                    draft.published
                      ? { text: t("опубликовано"), tone: "good" }
                      : { text: t("ждёт релиза"), tone: "warn" }
                  }
                />
                <dl className="rows">
                  {draft.link && (
                    <div className="row">
                      <dt>{t("Адрес игры")}</dt>
                      <dd>
                        <Address
                          value={draft.link}
                          what={t("адрес игры")}
                          full
                        />
                      </dd>
                    </div>
                  )}
                  {record && (
                    <>
                      <div className="row">
                        <dt>{t("Цена")}</dt>
                        <dd>
                          <RecordPrice
                            nano={record.price}
                            usd={record.priceUsd}
                          />
                        </dd>
                      </div>
                      {record.frozen && (
                        <div className="row">
                          <dt>{t("Состояние")}</dt>
                          <dd>
                            <span className="chip warn">
                              {t("запись заморожена")}
                            </span>
                          </dd>
                        </div>
                      )}
                      <div className="row">
                        <dt>{t("Релиз")}</dt>
                        <dd>
                          {record.current
                            ? release(record.current)
                            : t("Релизов в записи ещё нет.")}
                        </dd>
                      </div>
                    </>
                  )}
                </dl>
                <details>
                  <summary>{t("Данные записи и SDK")}</summary>
                  <dl className="rows">
                    {record && (
                      <div className="row">
                        <dt>{t("Запись")}</dt>
                        <dd>№{record.gameId}</dd>
                      </div>
                    )}
                    <div className="row">
                      <dt>GameKey</dt>
                      <dd>
                        <Address
                          value={draft.gameKey}
                          what={t("GameKey записи")}
                          kind="address"
                          full
                        />
                      </dd>
                    </div>
                    {record && (
                      <>
                        <div className="row">
                          <dt>{t("Издатель")}</dt>
                          <dd>
                            <Address
                              value={record.publisher}
                              what={t("адрес издателя")}
                              kind="address"
                            />
                          </dd>
                        </div>
                        <div className="row">
                          <dt>{t("Запасной кошелёк")}</dt>
                          <dd>
                            <Address
                              value={record.guardian}
                              what={t("адрес запасного кошелька")}
                              kind="address"
                            />
                          </dd>
                        </div>
                      </>
                    )}
                  </dl>
                  <p className="field-note">
                    {t(
                      "Впишите GameKey в свою игру: при запуске она получит его в",
                    )}{" "}
                    <code>Welcome.gameKey</code>{" "}
                    {t(
                      "и сможет проверить, что запущена из своей записи. Мастер EXE не меняет.",
                    )}
                  </p>
                </details>
                <Warnings items={draft.notes} />
                {draft.published && sharing === false && onEnableSharing && (
                  <div className="notice warn" role="status">
                    <p>
                      {t(
                        "Раздача сейчас выключена — включите её, чтобы игроки могли скачать вашу игру.",
                      )}
                    </p>
                    <div className="actions">
                      <button
                        type="button"
                        className="secondary-button small"
                        onClick={onEnableSharing}
                      >
                        {t("Включить раздачу")}
                      </button>
                    </div>
                  </div>
                )}
                {draft.published && record?.current && (
                  <p className="notice good" role="status">
                    {t("Опубликовано: {release}.", {
                      release: release(record.current),
                    })}{" "}
                    {draft.launcher
                      ? t(
                          "Публикация записана в журнал: чужой релиз в этой записи покажет «Это не вы? Заморозить».",
                        )
                      : t(
                          "Игроки увидят релиз сразу и обновятся своей кнопкой «Обновить». Публикация записана в журнал: чужой релиз в этой записи покажет «Это не вы? Заморозить».",
                        )}
                  </p>
                )}
                {outcome("release")}
                {!draft.launcher && preferences && (
                  <div className="publish-curator-row">
                    {(() => {
                      const inCollection = preferences.value.favorites.includes(
                        draft.gameKey,
                      );
                      return (
                        <>
                          <button
                            type="button"
                            className="secondary-button small"
                            aria-pressed={inCollection}
                            disabled={preferences.locked}
                            onClick={() =>
                              void preferences.toggleFavorite(draft.gameKey!)
                            }
                          >
                            <Icon name="bookmark" size={16} />{" "}
                            {inCollection
                              ? t("В вашей подборке куратора")
                              : t("Добавить в подборку куратора")}
                          </button>
                          <span className="field-note">
                            {inCollection
                              ? t(
                                  "Поделитесь адресом подборки ниже — подписчики увидят все ваши игры и отметки.",
                                )
                              : t(
                                  "Добавьте игру в свою подборку куратора, чтобы игроки находили все ваши игры по одному адресу.",
                                )}
                          </span>
                        </>
                      );
                    })()}
                  </div>
                )}
                {main(
                  draft.published
                    ? t("Опубликовать новую версию")
                    : t("Опубликовать релиз"),
                  () => void publish(draft),
                  // Silver while the signed release is awaited: pressing
                  // again would pack and give another link.
                  !draft.published && awaitedPlace !== "release",
                )}
              </section>
            )}
          </>
        )}
        <RecordManager
          records={mine}
          onChanged={(gameKey) => {
            onCuratorPublished?.();
            if (draft?.gameKey === gameKey) {
              void api
                .publishBind(draft.id, null)
                .then(refresh)
                .catch(() => undefined);
            }
          }}
        />
        {(vipTotal > 0n ||
          salesTotal > 0n ||
          curatorTotal > 0n ||
          authorPayouts.length > 0) &&
          income && (
            <section className="detail-card" aria-label={t("Выплаты автору")}>
              <CardHead title={t("Выплаты автору")} />
              {income.error && (
                <p className="notice warn" role="status">
                  {t(
                    "Не удалось прочитать новые выплаты, показаны сохранённые:",
                  )}{" "}
                  {income.error}
                </p>
              )}
              {(
                [
                  [t("VIP за 30 дней —"), vipTotal > 0n ? income.vip : null],
                  [
                    t("Продажи за 30 дней —"),
                    salesTotal > 0n ? income.sales : null,
                  ],
                  [
                    t("Подборкам за 30 дней —"),
                    curatorTotal > 0n ? income.curator : null,
                  ],
                ] as const
              ).map(
                ([label, sums]) =>
                  sums && (
                    <p key={label}>
                      {label} <Price nano={sums.recent} />
                      {t(", за всё время —")} <Price nano={sums.total} />.
                    </p>
                  ),
              )}
              {authorPayouts.length > 0 && (
                <ul className="rows">
                  {authorPayouts.map((payout, index) => {
                    const title =
                      mine.find((r) => r.tag === `№${payout.gameId}`)?.title ??
                      games.find((g) => g.gameId === payout.gameId)?.title ??
                      t("Игра №{id}", { id: payout.gameId });
                    return (
                      <li className="row" key={index}>
                        <div>
                          <h3>{title}</h3>
                          <p>
                            {day(payout.at)} ·{" "}
                            {payout.group === "vip"
                              ? "VIP"
                              : payout.group === "curator"
                                ? t("подборка")
                                : t("продажа")}{" "}
                            · <Price nano={payout.amount} />
                          </p>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>
          )}
        <CuratorListEditor
          rent={rent}
          refreshKey={`${collectionVersion}:${preferences?.value.favorites.length ?? 0}:${preferences?.value.unacceptable?.length ?? 0}`}
          sharing={sharing}
          onEnableSharing={onEnableSharing}
          onPublished={() => {
            setRecordsVersion((n) => n + 1);
            onCuratorPublished?.();
          }}
        />
      </div>
    </>
  );
}
