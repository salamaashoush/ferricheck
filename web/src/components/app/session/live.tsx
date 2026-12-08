import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowRight,
  Camera,
  Check,
  Globe,
  Laptop,
  MapPin,
  Maximize2,
  Minimize2,
  Monitor,
  Moon,
  Plus,
  RectangleHorizontal,
  RectangleVertical,
  RotateCw,
  Smartphone,
  Sun,
  SunMoon,
  Tablet,
  Terminal,
  X,
} from "lucide-react";
import { Suspense, createContext, lazy, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { FormEvent, ReactNode, RefObject } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { keys, sessionConsoleQuery, sessionReplayQuery } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { readFrameViewport } from "#/components/app/recorder/input";
import type { Command, Viewport } from "#/components/app/recorder/input";
import { MODE_HINT } from "#/components/app/recorder/panel";
import { Screen } from "#/components/app/recorder/screen";
import type { ScreenHandle } from "#/components/app/recorder/screen";
import { useRecorderSocket, wlandSocketUrl } from "#/components/app/recorder/socket";
import type {
  ActiveDisplay,
  Connection,
  ConsoleEntry,
  DisplayState,
  EmulationState,
  NetworkEntry,
  Offered,
  PageList,
  RecordedStep,
  RecorderMode,
  View,
} from "#/components/app/recorder/socket";
import { FramePlayer } from "#/components/app/run/browser";
import type { Mark, Segment } from "#/components/app/run/browser";
import { SessionDevtoolsDrawer } from "#/components/app/session/devtools-drawer";
import {
  DEVICE_PRESETS,
  GEOLOCATION_PRESETS,
  LOCALE_PRESETS,
  TIMEZONE_PRESETS,
  findDevicePreset,
  geolocationLabel,
  isNetworkError,
  matchGeolocationPreset,
  normalizeNavigationUrl,
} from "#/components/app/session/presets";
import type { ColorScheme, DeviceKind, DevicePreset, SetEmulation } from "#/components/app/session/presets";
import { LiveTunnelPopover, extractAllowlistEntry, isLocalTargetUrl } from "#/components/app/session/tunnel-connect";
import type { WaylandScreenHandle, WaylandScreenStatus } from "./wayland-screen";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { isOpen } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { count } from "#/lib/format";
import { useServerMeta } from "#/lib/meta";

const WaylandScreen = lazy(() => import("./wayland-screen"));

const NONE = "none";
const CUSTOM = "custom";

export type LiveControl = {
  org: string;
  project: string;
  connection: Connection;
  steps: RecordedStep[];
  mode: RecorderMode;
  notice: string | undefined;
  pages: PageList;
  picker: Offered | undefined;
  closePicker: () => void;
  send: (command: Command) => void;
  setView: (size: View) => void;
  rttMsRef: RefObject<number | null>;
  emulation: EmulationState | null;
  display: DisplayState | null;
  navigate: (url: string) => void;
  goBack: () => void;
  goForward: () => void;
  reload: () => void;
  newTab: (url?: string) => void;
  closePage: (page: string) => void;
  setEmulation: (patch: SetEmulation) => void;
  screen: RefObject<ScreenHandle | null>;
  viewport: Viewport | undefined;
};

export type LiveDevtools = {
  console: ConsoleEntry[];
  network: NetworkEntry[];
  consoleErrorCount: number;
  networkErrorCount: number;
  clearConsole: () => void;
  clearNetwork: () => void;
};

const LiveControlContext = createContext<LiveControl | null>(null);
const LiveDevtoolsContext = createContext<LiveDevtools | null>(null);

/**
 * Keeps the session's live socket open while it is open, for every tab
 * under it: the Live tab draws its frames, the Steps tab lists what the
 * recorder wrote. Control state and high-frequency DevTools streams live in
 * separate contexts so console/network bursts never re-render the canvas or
 * session chrome.
 */
export function LiveSession({
  org,
  project,
  session,
  children,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  children: ReactNode;
}) {
  const queryClient = useQueryClient();
  const screen = useRef<ScreenHandle>(null);
  const [viewport, setViewport] = useState<Viewport | undefined>(session.viewport ?? undefined);
  const viewportRef = useRef<Viewport | undefined>(viewport);
  const onFrame = useCallback((message: ArrayBuffer) => {
    screen.current?.frame(message);
    const parsedViewport = readFrameViewport(message);
    if (
      parsedViewport &&
      (!viewportRef.current ||
        viewportRef.current.width !== parsedViewport.width ||
        viewportRef.current.height !== parsedViewport.height)
    ) {
      viewportRef.current = parsedViewport;
      setViewport(parsedViewport);
    }
  }, []);
  const onEnded = useCallback(
    () => void queryClient.invalidateQueries({ queryKey: keys.sessions(org) }),
    [queryClient, org],
  );
  const {
    connection,
    steps,
    mode,
    notice,
    pages,
    picker,
    closePicker,
    send,
    setView,
    rttMsRef,
    console: consoleEntries,
    network: networkEntries,
    emulation,
    display,
    clearConsole,
    clearNetwork,
    navigate,
    goBack,
    goForward,
    reload,
    newTab,
    closePage,
    setEmulation,
  } = useRecorderSocket({ org, project, id: session.id, active: isOpen(session), onFrame, onEnded });

  const control = useMemo<LiveControl>(
    () => ({
      org,
      project,
      connection,
      steps,
      mode,
      notice,
      pages,
      picker,
      closePicker,
      send,
      setView,
      rttMsRef,
      emulation,
      display,
      navigate,
      goBack,
      goForward,
      reload,
      newTab,
      closePage,
      setEmulation,
      screen,
      viewport,
    }),
    [
      org,
      project,
      connection,
      steps,
      mode,
      notice,
      pages,
      picker,
      closePicker,
      send,
      setView,
      rttMsRef,
      emulation,
      display,
      navigate,
      goBack,
      goForward,
      reload,
      newTab,
      closePage,
      setEmulation,
      viewport,
    ],
  );

  const consoleErrorCount = useMemo(
    () => consoleEntries.filter((entry) => entry.level.toLowerCase() === "error").length,
    [consoleEntries],
  );
  const networkErrorCount = useMemo(
    () => networkEntries.filter((entry) => isNetworkError(entry)).length,
    [networkEntries],
  );
  const devtools = useMemo<LiveDevtools>(
    () => ({
      console: consoleEntries,
      network: networkEntries,
      consoleErrorCount,
      networkErrorCount,
      clearConsole,
      clearNetwork,
    }),
    [consoleEntries, networkEntries, consoleErrorCount, networkErrorCount, clearConsole, clearNetwork],
  );

  return (
    <LiveControlContext value={control}>
      <LiveDevtoolsContext value={devtools}>{children}</LiveDevtoolsContext>
    </LiveControlContext>
  );
}

export function useLive(): LiveControl {
  const live = useContext(LiveControlContext);
  if (!live) throw new Error("useLive outside a LiveSession");
  return live;
}

export function useOptionalLive(): LiveControl | null {
  return useContext(LiveControlContext);
}

export function useLiveDevtools(): LiveDevtools {
  const devtools = useContext(LiveDevtoolsContext);
  if (!devtools) throw new Error("useLiveDevtools outside a LiveSession");
  return devtools;
}

/** Isolated DevTools toggle button so error badge updates never re-render SessionScreen. */
function DevtoolsToggleButton({ open, onToggle }: { open: boolean; onToggle: () => void }) {
  const { consoleErrorCount, networkErrorCount } = useLiveDevtools();
  const totalDevtoolsErrors = consoleErrorCount + networkErrorCount;
  return (
    <Button
      type="button"
      variant={open ? "secondary" : "outline"}
      size="sm"
      aria-expanded={open}
      className="h-7 gap-1.5 px-2 text-xs"
      onClick={onToggle}
      title={open ? "Hide Live DevTools" : "Show Live DevTools (Console & Network)"}
    >
      <Terminal className="size-3.5" />
      <span className="hidden sm:inline">DevTools</span>
      {totalDevtoolsErrors > 0 && (
        <span className="rounded-sm bg-bad-subtle px-1 font-mono text-[11px] leading-4 text-bad-foreground tabular-nums">
          {count(totalDevtoolsErrors)}
        </span>
      )}
    </Button>
  );
}

/** Isolated DevTools drawer consumer subscribed solely to LiveDevtoolsContext. */
function LiveDevtoolsDrawer({ onClose }: { onClose: () => void }) {
  const devtools = useLiveDevtools();
  return (
    <SessionDevtoolsDrawer
      consoleEntries={devtools.console}
      networkEntries={devtools.network}
      onClearConsole={devtools.clearConsole}
      onClearNetwork={devtools.clearNetwork}
      onClose={onClose}
    />
  );
}

/** What the viewer waits on before the page appears, or while it is away. */
function waiting(session: BrowserSession, connection: Connection): string | undefined {
  if (session.stopRequested) return "Ending the session…";
  if (session.status === "queued") return `Waiting for a runner at ${session.locationName} to take the session…`;
  if (session.status === "starting") return `Starting a browser at ${session.locationName}…`;
  if (connection === "reconnecting") return "The connection dropped; reconnecting…";
  if (connection !== "live") return "Connecting to the browser…";
  return undefined;
}

/** A tab's name in the strip: its title, else its host, else what it is. */
function tabName(tab: PageList["pages"][number]): string {
  if (tab.title) return tab.title;
  if (!tab.url || tab.url === "about:blank") return "New tab";
  try {
    return new URL(tab.url).host || tab.url;
  } catch {
    return tab.url;
  }
}

function DeviceKindIcon({ kind, className }: { kind: DeviceKind; className?: string }) {
  if (kind === "phone") return <Smartphone className={className} aria-hidden />;
  if (kind === "tablet") return <Tablet className={className} aria-hidden />;
  if (kind === "laptop") return <Laptop className={className} aria-hidden />;
  return <Monitor className={className} aria-hidden />;
}

/**
 * The browser's tabs, the one shown selected, plus close (`×`) and New Tab (`+`) buttons.
 * Only the person in control switches, opens, or closes tabs, since every viewer sees the same tab.
 */
function PageTabs({
  pages,
  driving,
  onSelect,
  onNewTab,
  onClosePage,
}: {
  pages: PageList;
  driving: boolean;
  onSelect: (id: string) => void;
  onNewTab: () => void;
  onClosePage: (id: string) => void;
}) {
  if (pages.pages.length === 0) return null;
  const canClose = pages.pages.length > 1;
  return (
    <div className="flex items-end gap-1 border-b bg-sunken px-2 pt-1.5">
      <Tabs value={pages.watched ?? ""} onValueChange={onSelect} className="min-w-0 max-w-full">
        <TabsList
          aria-label="The browser's tabs"
          className="h-auto max-w-full justify-start gap-1 overflow-x-auto rounded-none bg-transparent p-0 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        >
          {pages.pages.map((tab) => {
            const title = tabName(tab);
            const active = tab.id === pages.watched;
            return (
              <div
                key={tab.id}
                role="none"
                className={cn(
                  "group relative inline-flex max-w-56 flex-none items-center rounded-t-md border border-b-0 transition-colors",
                  active
                    ? "-mb-px border-border bg-card text-foreground"
                    : "border-transparent bg-transparent text-muted-foreground hover:bg-muted/70 hover:text-foreground",
                )}
              >
                <TabsTrigger
                  value={tab.id}
                  disabled={!driving}
                  title={driving ? tab.url : "Take control to switch tabs"}
                  className={cn(
                    "h-8 max-w-52 flex-none justify-start gap-1.5 rounded-t-md border-0 bg-transparent px-2.5 py-0 text-xs font-medium shadow-none data-[state=active]:bg-transparent data-[state=active]:shadow-none",
                    canClose && "pr-7",
                  )}
                >
                  <Globe className={cn("size-3 shrink-0", active ? "text-foreground/70" : "text-faint")} aria-hidden />
                  <span className="truncate">{title}</span>
                </TabsTrigger>
                {canClose && (
                  <button
                    type="button"
                    disabled={!driving}
                    aria-label={`Close tab ${title}`}
                    title={driving ? `Close tab ${title}` : "Take control to close tabs"}
                    onPointerDown={(event) => event.stopPropagation()}
                    onMouseDown={(event) => event.stopPropagation()}
                    onClick={(event) => {
                      event.stopPropagation();
                      onClosePage(tab.id);
                    }}
                    className="absolute right-1 inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:pointer-events-none disabled:opacity-50"
                  >
                    <X className="size-3" aria-hidden />
                  </button>
                )}
              </div>
            );
          })}
        </TabsList>
      </Tabs>
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        className="mb-1 size-7 shrink-0 rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
        disabled={!driving}
        aria-label="Open new tab"
        title={driving ? "Open new tab" : "Take control to open a new tab"}
        onClick={onNewTab}
      >
        <Plus className="size-3.5" />
      </Button>
    </div>
  );
}

/** Popover for mid-session geolocation, locale and time zone emulation. */
function EnvironmentPopover({
  driving,
  geolocation,
  locale,
  timezone,
  onApply,
}: {
  driving: boolean;
  geolocation: { latitude: number; longitude: number; accuracy?: number | null } | null | undefined;
  locale: string | null | undefined;
  timezone: string | null | undefined;
  onApply: (patch: SetEmulation) => void;
}) {
  const [open, setOpen] = useState(false);
  const [geoChoice, setGeoChoice] = useState<string>(NONE);
  const [customLat, setCustomLat] = useState("");
  const [customLon, setCustomLon] = useState("");
  const [localeChoice, setLocaleChoice] = useState<string>(NONE);
  const [timezoneChoice, setTimezoneChoice] = useState<string>(NONE);
  const [geoError, setGeoError] = useState<string | null>(null);

  const syncFromCurrent = () => {
    setGeoError(null);
    if (!geolocation) {
      setGeoChoice(NONE);
      setCustomLat("");
      setCustomLon("");
    } else {
      const matched = matchGeolocationPreset(geolocation);
      if (matched) {
        setGeoChoice(matched.id);
        setCustomLat(String(matched.latitude));
        setCustomLon(String(matched.longitude));
      } else {
        setGeoChoice(CUSTOM);
        setCustomLat(String(geolocation.latitude));
        setCustomLon(String(geolocation.longitude));
      }
    }
    setLocaleChoice(locale || NONE);
    setTimezoneChoice(timezone || NONE);
  };

  const handleOpenChange = (next: boolean) => {
    if (next) syncFromCurrent();
    setOpen(next);
  };

  const applyEnvironment = () => {
    setGeoError(null);
    const patch: SetEmulation = {};

    if (geoChoice === NONE) {
      if (geolocation) patch.clearGeolocation = true;
    } else if (geoChoice === CUSTOM) {
      const lat = Number(customLat);
      const lon = Number(customLon);
      if (
        customLat.trim() === "" ||
        customLon.trim() === "" ||
        !Number.isFinite(lat) ||
        !Number.isFinite(lon) ||
        lat < -90 ||
        lat > 90 ||
        lon < -180 ||
        lon > 180
      ) {
        setGeoError("Enter latitude (-90 to 90) and longitude (-180 to 180).");
        return;
      }
      patch.geolocation = { latitude: lat, longitude: lon };
    } else {
      const preset = GEOLOCATION_PRESETS.find((p) => p.id === geoChoice);
      if (preset) {
        patch.geolocation = { latitude: preset.latitude, longitude: preset.longitude };
      }
    }

    if (localeChoice !== NONE && localeChoice !== (locale ?? "")) {
      patch.locale = localeChoice;
    }
    if (timezoneChoice !== NONE && timezoneChoice !== (timezone ?? "")) {
      patch.timezone = timezoneChoice;
    }

    const hasPatch =
      patch.clearGeolocation === true || patch.geolocation != null || patch.locale != null || patch.timezone != null;

    if (hasPatch) {
      onApply(patch);
      toast.success("Emulation updated");
    }
    setOpen(false);
  };

  const clearGeoNow = () => {
    onApply({ clearGeolocation: true });
    setGeoChoice(NONE);
    setCustomLat("");
    setCustomLon("");
    setGeoError(null);
    toast.success("Geolocation cleared");
    setOpen(false);
  };

  const geoBadge = geolocationLabel(geolocation);
  const triggerLabel = geoBadge ?? locale ?? timezone ?? "Locale & Geo";
  const hasOverride = Boolean(geolocation || locale || timezone);

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant={hasOverride ? "secondary" : "outline"}
          size="sm"
          className="h-7 gap-1.5 px-2 text-xs"
          disabled={!driving}
          aria-label="Geolocation, locale and time zone emulation"
          title={driving ? "Geolocation, locale & time zone" : "Take control to change emulation"}
        >
          <MapPin className="size-3.5 shrink-0" aria-hidden />
          <span className="hidden max-w-28 truncate lg:inline">{triggerLabel}</span>
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 p-3">
        <div className="flex flex-col gap-3">
          <div className="flex items-center justify-between">
            <h3 className="type-label text-foreground">Location & Locale</h3>
            {geolocation && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 px-2 text-xs text-muted-foreground"
                onClick={clearGeoNow}
              >
                Clear location
              </Button>
            )}
          </div>

          <div className="flex flex-col gap-1.5">
            <Label htmlFor="live-geo-select" className="type-meta text-muted-foreground">
              Geolocation
            </Label>
            <Select
              value={geoChoice}
              onValueChange={(value) => {
                setGeoChoice(value);
                setGeoError(null);
              }}
            >
              <SelectTrigger id="live-geo-select" size="sm" aria-label="Geolocation preset">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>None / Default</SelectItem>
                {GEOLOCATION_PRESETS.map((preset) => (
                  <SelectItem key={preset.id} value={preset.id}>
                    {preset.label} ({preset.latitude.toFixed(2)}, {preset.longitude.toFixed(2)})
                  </SelectItem>
                ))}
                <SelectItem value={CUSTOM}>Custom lat / lng…</SelectItem>
              </SelectContent>
            </Select>
          </div>

          {geoChoice === CUSTOM && (
            <div className="grid grid-cols-2 gap-2">
              <div className="flex flex-col gap-1">
                <Label htmlFor="live-geo-lat" className="type-meta text-muted-foreground">
                  Latitude
                </Label>
                <Input
                  id="live-geo-lat"
                  type="number"
                  step="any"
                  min={-90}
                  max={90}
                  placeholder="40.7128"
                  value={customLat}
                  onChange={(event) => setCustomLat(event.target.value)}
                  className="h-8 font-mono text-xs"
                />
              </div>
              <div className="flex flex-col gap-1">
                <Label htmlFor="live-geo-lon" className="type-meta text-muted-foreground">
                  Longitude
                </Label>
                <Input
                  id="live-geo-lon"
                  type="number"
                  step="any"
                  min={-180}
                  max={180}
                  placeholder="-74.0060"
                  value={customLon}
                  onChange={(event) => setCustomLon(event.target.value)}
                  className="h-8 font-mono text-xs"
                />
              </div>
            </div>
          )}

          {geoError && <p className="type-meta text-bad-foreground">{geoError}</p>}

          <div className="flex flex-col gap-1.5">
            <Label htmlFor="live-locale-select" className="type-meta text-muted-foreground">
              Locale
            </Label>
            <Select value={localeChoice} onValueChange={setLocaleChoice}>
              <SelectTrigger id="live-locale-select" size="sm" aria-label="Locale">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>Browser default</SelectItem>
                {LOCALE_PRESETS.map((item) => (
                  <SelectItem key={item.value} value={item.value}>
                    {item.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          <div className="flex flex-col gap-1.5">
            <Label htmlFor="live-tz-select" className="type-meta text-muted-foreground">
              Time zone
            </Label>
            <Select value={timezoneChoice} onValueChange={setTimezoneChoice}>
              <SelectTrigger id="live-tz-select" size="sm" aria-label="Time zone">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>Browser default</SelectItem>
                {TIMEZONE_PRESETS.map((item) => (
                  <SelectItem key={item.value} value={item.value}>
                    {item.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="outline" size="sm" className="h-7" onClick={() => setOpen(false)}>
              Cancel
            </Button>
            <Button type="button" size="sm" className="h-7" onClick={applyEnvironment}>
              Apply
            </Button>
          </div>
        </div>
      </PopoverContent>
    </Popover>
  );
}

/**
 * The session's page as its runner sees it now. Input reaches it only from
 * the person holding control; everyone else watches.
 */
export function SessionScreen({
  org,
  project,
  session,
  me,
}: {
  org?: string;
  project?: string;
  session: BrowserSession;
  me: string | undefined;
}) {
  const live = useLive();
  const { screen, send, setView, picker, closePicker, rttMsRef } = live;
  const effectiveOrg = org ?? live.org;
  const effectiveProject = project ?? live.project;
  const stageRef = useRef<HTMLDivElement>(null);
  const urlInputRef = useRef<HTMLInputElement>(null);
  const waylandRef = useRef<WaylandScreenHandle>(null);
  const [fullscreen, setFullscreen] = useState(false);
  const [devtoolsOpen, setDevtoolsOpen] = useState(false);
  const [editingUrl, setEditingUrl] = useState(false);
  const [urlDraft, setUrlDraft] = useState("");
  const [tunnelPopoverOpen, setTunnelPopoverOpen] = useState(false);
  const [suggestedTunnelHost, setSuggestedTunnelHost] = useState<string | null>(null);
  const [preferredDisplay, setPreferredDisplay] = useState<ActiveDisplay | null>(null);
  const [waylandFallback, setWaylandFallback] = useState(false);
  const [waylandConnected, setWaylandConnected] = useState(false);

  useEffect(() => {
    const onFullscreen = () => {
      setFullscreen(document.fullscreenElement === stageRef.current);
    };
    document.addEventListener("fullscreenchange", onFullscreen);
    return () => document.removeEventListener("fullscreenchange", onFullscreen);
  }, []);

  useEffect(() => {
    setPreferredDisplay(null);
    setWaylandFallback(false);
    setWaylandConnected(false);
  }, [session.id]);

  const pause = waiting(session, live.connection);
  const driving = !pause && session.driver?.userId !== undefined && session.driver.userId === me;

  const prevDrivingRef = useRef(driving);
  useEffect(() => {
    if (driving && !prevDrivingRef.current) {
      setWaylandFallback(false);
    }
    prevDrivingRef.current = driving;
  }, [driving]);

  const waylandAvailable = Boolean(
    live.display?.available.includes("wayland") ||
    live.display?.active === "wayland" ||
    session.activeDisplay === "wayland",
  );
  const usingWayland = driving && waylandAvailable && !waylandFallback && preferredDisplay !== "screencast";
  const wlandUrl = useMemo(
    () =>
      usingWayland && typeof window !== "undefined" ? wlandSocketUrl(effectiveOrg, effectiveProject, session.id) : "",
    [usingWayland, effectiveOrg, effectiveProject, session.id],
  );

  // Stop JPEG screencast encoding while viewing the native Wayland stream;
  // when toggling back, <Screen>'s layout effect resumes setView with its size.
  useEffect(() => {
    if (usingWayland) {
      setView({ width: 0, height: 0 });
    } else {
      setWaylandConnected(false);
    }
  }, [usingWayland, setView]);

  // Native <select> popups render directly in Wayland, so clear any screencast picker.
  useEffect(() => {
    if (usingWayland && picker) {
      closePicker();
    }
  }, [usingWayland, picker, closePicker]);

  const handleWaylandStatus = useCallback((status: WaylandScreenStatus) => {
    setWaylandConnected(status === "connected");
  }, []);

  const handleWaylandFallback = useCallback((_reason: string) => {
    setWaylandConnected(false);
    setWaylandFallback(true);
  }, []);
  const watched = live.pages.pages.find((tab) => tab.id === live.pages.watched)?.url;
  const currentUrl = watched && watched !== "about:blank" ? watched : (session.url ?? "about:blank");

  const effectiveViewport = live.emulation?.viewport ?? live.viewport ?? session.viewport ?? undefined;
  const effectiveDevice =
    live.emulation !== null ? (live.emulation.device ?? undefined) : (session.device ?? undefined);
  const effectiveColorScheme: ColorScheme | null | undefined =
    live.emulation?.colorScheme ?? session.colorScheme ?? undefined;
  const effectiveLocale = live.emulation?.locale ?? session.locale ?? undefined;
  const effectiveTimezone = live.emulation?.timezone ?? session.timezone ?? undefined;
  const effectiveGeo = live.emulation !== null ? live.emulation.geolocation : (session.geolocation ?? undefined);

  const activePreset = findDevicePreset(effectiveViewport, effectiveDevice);
  const isPortrait = effectiveViewport ? effectiveViewport.height > effectiveViewport.width : false;

  const page =
    session.recorder && session.url
      ? `The page at ${session.url}`
      : watched && watched !== "about:blank"
        ? `The session's page at ${watched}`
        : "The session's page";

  const select = (pageId: string) => live.send({ type: "select_page", page: pageId });

  const submitUrl = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!driving) return;
    const normalized = normalizeNavigationUrl(urlDraft);
    if (!normalized) {
      toast.error("Enter a valid http:// or https:// URL");
      return;
    }
    live.navigate(normalized);
    setUrlDraft(normalized);
    setEditingUrl(false);
    urlInputRef.current?.blur();
    if (isLocalTargetUrl(normalized) && !session.tunnel && !session.proxy) {
      const hostPort = extractAllowlistEntry(normalized);
      setSuggestedTunnelHost(hostPort);
      setTunnelPopoverOpen(true);
      toast.info(`Connect a localhost tunnel so the remote browser can reach ${hostPort ?? "your local app"}`);
    }
  };

  const applyDevicePreset = (preset: DevicePreset) => {
    const isDesktop = preset.kind === "desktop" || preset.kind === "laptop";
    live.setEmulation({
      device: isDesktop ? "" : preset.shortLabel,
      viewport: preset.viewport,
      screen: preset.screen,
      userAgent: preset.userAgent ?? "",
    });
  };

  const rotateViewport = () => {
    if (!driving || !effectiveViewport) return;
    live.setEmulation({
      viewport: { width: effectiveViewport.height, height: effectiveViewport.width },
    });
  };

  const captureScreenshot = async () => {
    const triggerDownload = (url: string, revoke: boolean) => {
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = `session-${session.id}.png`;
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      if (revoke) URL.revokeObjectURL(url);
      toast.success("Screenshot saved");
    };
    if (usingWayland) {
      const blob = await waylandRef.current?.capturePng();
      if (!blob) {
        toast.error("No live frame available yet");
        return;
      }
      triggerDownload(URL.createObjectURL(blob), true);
      return;
    }
    const canvas = stageRef.current?.querySelector("canvas");
    if (!canvas || canvas.width === 0 || canvas.height === 0) {
      toast.error("No live frame available yet");
      return;
    }
    if (typeof canvas.toBlob === "function") {
      canvas.toBlob((blob) => {
        if (!blob) {
          toast.error("Could not capture screenshot");
          return;
        }
        triggerDownload(URL.createObjectURL(blob), true);
      }, "image/png");
    } else {
      triggerDownload(canvas.toDataURL("image/png"), false);
    }
  };

  const toggleFullscreen = () => {
    const element = stageRef.current;
    if (!element) return;
    if (document.fullscreenElement === element) {
      void document.exitFullscreen().catch(() => undefined);
    } else if (typeof element.requestFullscreen === "function") {
      void element.requestFullscreen().catch(() => undefined);
    }
  };

  const displayedUrl = editingUrl ? urlDraft : currentUrl;
  const deviceButtonLabel = effectiveDevice
    ? effectiveDevice
    : activePreset
      ? activePreset.shortLabel
      : effectiveViewport
        ? `${effectiveViewport.width}×${effectiveViewport.height}`
        : "Viewport";

  return (
    <div ref={stageRef} className={cn("flex flex-col gap-2", fullscreen && "h-full justify-center bg-background p-4")}>
      <div className="overflow-hidden rounded-lg border bg-card">
        <PageTabs
          pages={live.pages}
          driving={driving}
          onSelect={select}
          onNewTab={() => live.newTab()}
          onClosePage={live.closePage}
        />

        <div
          role="toolbar"
          aria-label="Live session toolbar"
          className="flex flex-wrap items-center gap-1.5 bg-card px-2 py-1.5"
        >
          {/* Browser history & reload controls */}
          <div className="flex shrink-0 items-center gap-0.5">
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="size-7"
              disabled={!driving}
              aria-label="Back"
              title={driving ? "Back" : "Take control to navigate"}
              onClick={() => live.goBack()}
            >
              <ArrowLeft className="size-3.5" />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="size-7"
              disabled={!driving}
              aria-label="Forward"
              title={driving ? "Forward" : "Take control to navigate"}
              onClick={() => live.goForward()}
            >
              <ArrowRight className="size-3.5" />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="size-7"
              disabled={!driving}
              aria-label="Reload"
              title={driving ? "Reload" : "Take control to reload"}
              onClick={() => live.reload()}
            >
              <RotateCw className="size-3.5" />
            </Button>
          </div>

          {/* Editable address bar */}
          <form
            onSubmit={submitUrl}
            className="flex min-w-44 flex-1 items-center gap-1.5 rounded-md border bg-sunken px-2 py-0.5 focus-within:ring-2 focus-within:ring-ring"
          >
            <Globe className="size-3.5 shrink-0 text-faint" aria-hidden />
            <input
              ref={urlInputRef}
              type="text"
              aria-label="Address bar"
              readOnly={!driving}
              value={displayedUrl}
              placeholder="https://example.com"
              title={driving ? "Enter URL and press Enter to navigate" : "Take control to navigate"}
              onFocus={() => {
                if (!driving) return;
                setUrlDraft(currentUrl === "about:blank" ? "" : currentUrl);
                setEditingUrl(true);
              }}
              onBlur={() => setEditingUrl(false)}
              onChange={(event) => setUrlDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  setEditingUrl(false);
                  setUrlDraft(currentUrl);
                  urlInputRef.current?.blur();
                }
              }}
              className={cn(
                "min-w-0 flex-1 bg-transparent font-mono type-meta text-foreground outline-none placeholder:text-muted-foreground",
                !driving && "cursor-default",
              )}
            />
            {currentUrl && currentUrl !== "about:blank" && (
              <CopyButton value={currentUrl} label="Copy URL" className="-mr-1 size-6" />
            )}
          </form>

          {/* Emulation controls */}
          <div className="flex shrink-0 items-center gap-1">
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-7 gap-1.5 px-2 font-mono text-xs tabular-nums"
                  disabled={!driving}
                  aria-label="Device and viewport preset"
                  title={
                    driving
                      ? effectiveViewport
                        ? `Viewport ${effectiveViewport.width}×${effectiveViewport.height} — change device`
                        : "Select device or viewport preset"
                      : "Take control to change device or viewport"
                  }
                >
                  <DeviceKindIcon kind={activePreset?.kind ?? "desktop"} className="size-3.5 shrink-0 text-faint" />
                  <span className="max-w-28 truncate">{deviceButtonLabel}</span>
                  {effectiveViewport && (
                    <span className="hidden text-faint xl:inline">
                      {effectiveViewport.width}×{effectiveViewport.height}
                    </span>
                  )}
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-56">
                <DropdownMenuLabel className="type-label text-faint">Device & Viewport</DropdownMenuLabel>
                {DEVICE_PRESETS.map((preset) => {
                  const selected = activePreset?.id === preset.id;
                  return (
                    <DropdownMenuItem
                      key={preset.id}
                      onSelect={() => applyDevicePreset(preset)}
                      className="flex items-center justify-between gap-2"
                    >
                      <span className="flex items-center gap-2">
                        <DeviceKindIcon kind={preset.kind} className="size-3.5 text-muted-foreground" />
                        <span>{preset.shortLabel}</span>
                      </span>
                      <span className="flex items-center gap-1.5 font-mono type-meta text-faint tabular-nums">
                        {preset.viewport.width}×{preset.viewport.height}
                        <Check className={cn("size-3.5 text-foreground", !selected && "invisible")} />
                      </span>
                    </DropdownMenuItem>
                  );
                })}
              </DropdownMenuContent>
            </DropdownMenu>

            <Button
              type="button"
              variant="outline"
              size="icon-sm"
              className="size-7"
              disabled={!driving || !effectiveViewport}
              aria-label={isPortrait ? "Rotate to landscape" : "Rotate to portrait"}
              title={
                !driving ? "Take control to rotate viewport" : isPortrait ? "Rotate to landscape" : "Rotate to portrait"
              }
              onClick={rotateViewport}
            >
              {isPortrait ? <RectangleHorizontal className="size-3.5" /> : <RectangleVertical className="size-3.5" />}
            </Button>

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant={effectiveColorScheme ? "secondary" : "outline"}
                  size="sm"
                  className="h-7 gap-1 px-2 text-xs"
                  disabled={!driving}
                  aria-label="Color scheme emulation"
                  title={
                    driving
                      ? `Color scheme: ${effectiveColorScheme ?? "No preference"}`
                      : "Take control to change color scheme"
                  }
                >
                  {effectiveColorScheme === "dark" ? (
                    <Moon className="size-3.5" aria-hidden />
                  ) : effectiveColorScheme === "light" ? (
                    <Sun className="size-3.5" aria-hidden />
                  ) : (
                    <SunMoon className="size-3.5" aria-hidden />
                  )}
                  <span className="hidden capitalize xl:inline">{effectiveColorScheme ?? "System"}</span>
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-44">
                <DropdownMenuLabel className="type-label text-faint">Color scheme</DropdownMenuLabel>
                <DropdownMenuItem onSelect={() => live.setEmulation({ colorScheme: "light" })}>
                  <Sun className="size-3.5" />
                  <span className="flex-1">Light</span>
                  <Check className={cn("size-3.5", effectiveColorScheme !== "light" && "invisible")} />
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => live.setEmulation({ colorScheme: "dark" })}>
                  <Moon className="size-3.5" />
                  <span className="flex-1">Dark</span>
                  <Check className={cn("size-3.5", effectiveColorScheme !== "dark" && "invisible")} />
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem disabled>
                  <SunMoon className="size-3.5" />
                  <span className="flex-1">No preference</span>
                  <Check className={cn("size-3.5", effectiveColorScheme != null && "invisible")} />
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>

            <EnvironmentPopover
              driving={driving}
              geolocation={effectiveGeo}
              locale={effectiveLocale}
              timezone={effectiveTimezone}
              onApply={live.setEmulation}
            />

            <LiveTunnelPopover
              org={effectiveOrg}
              project={effectiveProject}
              session={session}
              currentUrl={currentUrl}
              driving={driving}
              onReload={live.reload}
              externalOpen={tunnelPopoverOpen}
              onExternalOpenChange={(next) => {
                setTunnelPopoverOpen(next);
                if (!next) setSuggestedTunnelHost(null);
              }}
              suggestedHostPort={suggestedTunnelHost}
            />
          </div>

          {/* Display mode, DevTools, Screenshot & Fullscreen */}
          <div className="flex shrink-0 items-center gap-1">
            {waylandAvailable && driving && (
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                aria-label="Live display mode"
                value={usingWayland ? "wayland" : "screencast"}
                onValueChange={(next) => {
                  if (next !== "wayland" && next !== "screencast") return;
                  if (next === "wayland") setWaylandFallback(false);
                  setPreferredDisplay(next);
                }}
              >
                <ToggleGroupItem
                  value="wayland"
                  className="h-7 px-2 text-xs text-muted-foreground data-[state=on]:text-foreground"
                  title="Native Wayland display (wland)"
                >
                  Wayland
                </ToggleGroupItem>
                <ToggleGroupItem
                  value="screencast"
                  className="h-7 px-2 text-xs text-muted-foreground data-[state=on]:text-foreground"
                  title="Browser frame screencast"
                >
                  Screencast
                </ToggleGroupItem>
              </ToggleGroup>
            )}
            <DevtoolsToggleButton open={devtoolsOpen} onToggle={() => setDevtoolsOpen((open) => !open)} />
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-7 gap-1.5 px-2 text-xs"
              disabled={usingWayland ? !waylandConnected : !live.viewport}
              onClick={() => void captureScreenshot()}
              title="Save PNG screenshot"
            >
              <Camera className="size-3.5" />
              <span className="hidden md:inline">Screenshot</span>
            </Button>
            <Button
              type="button"
              variant="outline"
              size="icon-sm"
              className="size-7"
              aria-label={fullscreen ? "Exit fullscreen" : "Enter fullscreen"}
              title={fullscreen ? "Exit fullscreen" : "Enter fullscreen"}
              onClick={toggleFullscreen}
            >
              {fullscreen ? <Minimize2 className="size-3.5" /> : <Maximize2 className="size-3.5" />}
            </Button>
          </div>
        </div>
      </div>

      {session.recorder && driving && MODE_HINT[live.mode] && (
        <p className="type-meta text-muted-foreground">{MODE_HINT[live.mode]}</p>
      )}

      {/* Live display surface */}
      {usingWayland ? (
        <Suspense
          fallback={
            <div
              aria-busy="true"
              className="relative mx-auto flex w-full items-center justify-center overflow-hidden rounded-lg border bg-sunken px-6 text-center text-muted-foreground"
              style={{
                aspectRatio: effectiveViewport ? effectiveViewport.width / effectiveViewport.height : 16 / 10,
                maxWidth: `calc(70vh * ${effectiveViewport ? effectiveViewport.width / effectiveViewport.height : 16 / 10})`,
              }}
            >
              Connecting to Wayland display…
            </div>
          }
        >
          <WaylandScreen
            ref={waylandRef}
            url={wlandUrl}
            driving={driving}
            label={driving ? `${page}; you are in control` : page}
            aspectRatio={effectiveViewport ? effectiveViewport.width / effectiveViewport.height : 16 / 10}
            placeholder={pause ?? "Connecting to Wayland display…"}
            onStatus={handleWaylandStatus}
            onFallback={handleWaylandFallback}
          />
        </Suspense>
      ) : (
        <Screen
          ref={screen}
          send={send}
          onView={setView}
          picker={picker}
          onPickerClose={closePicker}
          rttMsRef={rttMsRef}
          enabled={driving}
          label={driving ? `${page}; you are in control` : page}
          placeholder={pause ?? "Waiting for the first frame…"}
        />
      )}

      <p className="type-meta text-faint">
        {driving
          ? usingWayland
            ? "You are in control via Wayland: clicks, keys and scrolling reach the page."
            : "You are in control: clicks, keys and scrolling reach the page."
          : waylandAvailable
            ? "Watching via screencast. Take control to switch to native Wayland."
            : "Watching. The view follows the tab in use: the one opened, loaded or given input last, by anyone."}
        {live.notice && <span className="ml-2 text-warn-foreground">{live.notice}</span>}
      </p>

      {devtoolsOpen && <LiveDevtoolsDrawer onClose={() => setDevtoolsOpen(false)} />}
    </div>
  );
}

/** The pages a session visited as the player's segments, each until the next. */
function segments(pages: { atMs: number; kind: string; url: string; title?: string | null }[], end: number): Segment[] {
  const shown = pages.filter((page) => page.kind !== "closed" && page.url !== "about:blank");
  return shown.map((page, i) => {
    const next = shown[i + 1]?.atMs ?? end;
    return {
      id: `${page.atMs}-${i}`,
      title: page.title || page.url,
      status: "passed",
      startMs: page.atMs,
      durationMs: Math.max(1, next - page.atMs),
    };
  });
}

/** What the session showed, kept after it ended: frames on the session's clock. */
export function SessionReplay({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const { plans } = useServerMeta();
  const replay = useQuery(sessionReplayQuery(org, project, session.id));
  const logged = useQuery(sessionConsoleQuery(org, project, session.id));
  const [atMs, setAtMs] = useState(0);
  if (!session.replay) {
    return (
      <Panel>
        <EmptyState
          variant="inline"
          title="This session kept no replay."
          description={
            !session.record
              ? "It was opened to keep none, or the organization keeps no replays of sessions."
              : session.endedReason === "runner_lost"
                ? "Its runner stopped responding before the replay's first checkpoint, 30 seconds in."
                : session.startedAt
                  ? "Its browser never showed a page, or the replay could not be kept."
                  : "Its browser never started."
          }
        />
      </Panel>
    );
  }
  const kept = replay.data;
  if (!kept) return <div aria-busy="true" className="aspect-video animate-pulse rounded-lg border bg-sunken" />;
  const end = Math.max(kept.durationMs, ...kept.frames.map((frame) => frame.atMs));
  const marks: Mark[] = (logged.data?.entries ?? [])
    .filter((entry) => entry.level === "error" && entry.atMs != null)
    .map((entry) => ({ atMs: entry.atMs ?? 0, label: `Console error: ${entry.text.slice(0, 120)}` }));
  return (
    <div className="flex flex-col gap-2">
      <FramePlayer
        steps={segments(kept.pages, end)}
        frames={kept.frames}
        frameUrl={(frame) =>
          `/api/v1/orgs/${org}/projects/${project}/sessions/${session.id}/replay/frames/${kept.frames.indexOf(frame)}`
        }
        atMs={atMs}
        onSeek={setAtMs}
        durationMs={end}
        marks={marks}
        clock="session"
        noun="page"
      />
      {kept.truncated && (
        <p className="type-meta text-faint">
          {plans
            ? "The frames stop where they reached the plan's size limit for a replay."
            : "The frames stop where they reached the server limit for a replay."}
        </p>
      )}
      {session.endedReason === "runner_lost" && (
        <p className="type-meta text-faint">
          Its runner stopped responding, so the replay ends at its last checkpoint, up to 30 seconds before the runner
          went.
        </p>
      )}
    </div>
  );
}
