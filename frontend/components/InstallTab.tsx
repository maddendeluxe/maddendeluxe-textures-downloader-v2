import { useState, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import DirectoryPicker from "./DirectoryPicker";
import InstallButton from "./InstallButton";
import ProgressDisplay from "./ProgressDisplay";
import ExistingFolderDialog from "./ExistingFolderDialog";
import { TARGET_FOLDER, REPO_NAME } from "../config";
import { baseForChoice } from "../packTarget";
import type { PackTarget, PackInstallResult } from "../packTarget";

/** The repository's own base; the pack's base is read from the release chosen (baseForChoice) */
const DEFAULT_BASE = REPO_NAME.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");

interface ProgressPayload {
  stage: string;
  message: string;
  percent: number | null;
}

type InstallStatus = "idle" | "installing" | "complete" | "error";

interface InstallTabProps {
  texturesDir: string;
  setTexturesDir: (dir: string) => void;
  gitAvailable: boolean | null;
  gitError: string;
  /** PenguinScreen2 target; null for the PCSX2 target */
  packTarget: PackTarget | null;
  onPackTargetChange: (pack: PackTarget | null) => void;
  /** Set when a launcher named the target, folder and version: the player is not asked again */
  lockedByLauncher: boolean;
  githubToken: string | null;
  onInstallComplete: (commitSha: string) => void;
}

function InstallTab({
  texturesDir,
  setTexturesDir,
  gitAvailable,
  gitError,
  packTarget,
  onPackTargetChange,
  lockedByLauncher,
  githubToken,
  onInstallComplete,
}: InstallTabProps) {
  const [tags, setTags] = useState<string[]>([]);
  // The PenguinScreen2 install reports its own commit; the PCSX2 install asks for main's.
  const packInstallRef = useRef(false);

  useEffect(() => {
    if (!packTarget) return;
    invoke<string[]>("list_pack_tags", { githubToken })
      .then(setTags)
      .catch((e) => console.error("Failed to list the pack's releases:", e));
  }, [packTarget !== null, githubToken]);

  // Once the release list is read, the base follows the release chosen (a launcher's choice stays).
  useEffect(() => {
    if (!packTarget || lockedByLauncher) return;
    const base = baseForChoice(packTarget.gitRef, tags, DEFAULT_BASE);
    if (base !== packTarget.base) onPackTargetChange({ ...packTarget, base });
  }, [tags]);

  const [showFolderDialog, setShowFolderDialog] = useState(false);
  const [installStatus, setInstallStatus] = useState<InstallStatus>("idle");
  const [progressMessages, setProgressMessages] = useState<string[]>([]);
  const [progressPercent, setProgressPercent] = useState<number | null>(null);
  const [currentStage, setCurrentStage] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  // Listen for progress events
  useEffect(() => {
    const unlisten = listen<ProgressPayload>("install-progress", (event) => {
      const { stage, message, percent } = event.payload;

      setCurrentStage(stage);
      setProgressMessages((prev) => [...prev, message]);
      if (percent !== null) {
        setProgressPercent(percent);
      }

      if (stage === "complete" && !packInstallRef.current) {
        setInstallStatus("complete");
        // Get the latest commit SHA and notify parent
        invoke<string>("get_latest_commit")
          .then((sha) => onInstallComplete(sha))
          .catch(console.error);
      }
    });

    return () => {
      unlisten.then((fn) => fn());
    };
  }, [onInstallComplete]);

  const handleStartInstall = async () => {
    if (!texturesDir) {
      setErrorMessage("Please select a textures directory first");
      return;
    }

    try {
      const exists = packTarget
        ? await invoke<boolean>("check_existing_pack", { texturesDir, base: packTarget.base })
        : await invoke<boolean>("check_existing_folder", { texturesDir });

      if (exists) {
        setShowFolderDialog(true);
        return;
      }

      await startInstallation();
    } catch (e) {
      setErrorMessage(`Error: ${e}`);
    }
  };

  const startInstallation = async () => {
    setInstallStatus("installing");
    setProgressMessages([]);
    setProgressPercent(0);
    setCurrentStage(null);
    setErrorMessage(null);

    try {
      if (packTarget) {
        packInstallRef.current = true;
        const result = await invoke<PackInstallResult>("start_pack_installation", {
          texturesDir,
          pack: packTarget,
        });
        setInstallStatus("complete");
        onInstallComplete(result.commitSha);
      } else {
        packInstallRef.current = false;
        await invoke("start_installation", { texturesDir });
      }
    } catch (e) {
      setInstallStatus("error");
      setErrorMessage(`Installation failed: ${e}`);
    }
  };

  const handleBackup = async () => {
    setShowFolderDialog(false);
    try {
      const backupName = packTarget
        ? await invoke<string>("backup_existing_pack", { texturesDir, base: packTarget.base })
        : await invoke<string>("backup_existing_folder", { texturesDir });
      setProgressMessages([`Backed up existing folder to: ${backupName}`]);
      await startInstallation();
    } catch (e) {
      setErrorMessage(`Backup failed: ${e}`);
    }
  };

  const handleDelete = async () => {
    setShowFolderDialog(false);
    try {
      if (packTarget) {
        await invoke("delete_existing_pack", { texturesDir, base: packTarget.base });
      } else {
        await invoke("delete_existing_folder", { texturesDir });
      }
      setProgressMessages(["Deleted existing folder"]);
      await startInstallation();
    } catch (e) {
      setErrorMessage(`Delete failed: ${e}`);
    }
  };

  const handleCancel = () => {
    setShowFolderDialog(false);
  };

  const isInstalling = installStatus === "installing";

  return (
    <>
      <div className="space-y-4">
        {/* Git availability warning */}
        {gitAvailable === false && (
          <div className="bg-red-900/50 border border-red-700 rounded-lg p-4">
            <p className="text-red-200 font-medium">Git not available</p>
            <p className="text-red-300 text-sm mt-1">{gitError}</p>
          </div>
        )}

        {/* Where to install: the PCSX2 layout, or one named pack folder for PenguinScreen2 */}
        <div className="space-y-2">
          <label className="block text-sm font-medium text-zinc-300">Emulator</label>
          <select
            value={packTarget ? "penguinscreen2" : "pcsx2"}
            onChange={(e) =>
              onPackTargetChange(
                e.target.value === "penguinscreen2" ? { base: baseForChoice("main", tags, DEFAULT_BASE), gitRef: "main" } : null
              )
            }
            disabled={isInstalling || lockedByLauncher}
            className="w-full px-3 py-2 bg-zinc-700 border border-zinc-600 rounded text-zinc-100"
          >
            <option value="pcsx2">PCSX2 (the whole {TARGET_FOLDER} folder)</option>
            <option value="penguinscreen2">PenguinScreen2 (one named texture pack folder)</option>
          </select>
          {packTarget && (
            <>
              <label className="block text-sm font-medium text-zinc-300">Texture pack release</label>
              <input
                list="pack-releases"
                value={packTarget.gitRef}
                onChange={(e) => {
                  const gitRef = e.target.value.trim();
                  onPackTargetChange({ base: baseForChoice(gitRef, tags, DEFAULT_BASE), gitRef });
                }}
                disabled={isInstalling || lockedByLauncher}
                className="w-full px-3 py-2 bg-zinc-700 border border-zinc-600 rounded text-zinc-100"
              />
              <datalist id="pack-releases">
                <option value="main" />
                {tags.map((t) => (
                  <option key={t} value={t} />
                ))}
              </datalist>
              <p className="text-xs text-zinc-500">
                Installs into {TARGET_FOLDER}/replacements/{packTarget.base}--v&lt;version&gt;; MODS, alternates and
                JSGME go to {TARGET_FOLDER}/{packTarget.base}.
                {lockedByLauncher && " Chosen by the launcher."}
              </p>
            </>
          )}
        </div>

        <DirectoryPicker
          value={texturesDir}
          onChange={setTexturesDir}
          disabled={isInstalling || lockedByLauncher}
        />

        <InstallButton
          onClick={handleStartInstall}
          disabled={!texturesDir || isInstalling || gitAvailable === false}
          isInstalling={isInstalling}
        />

        {/* Error message */}
        {errorMessage && (
          <div className="p-3 bg-red-900/30 border border-red-800 rounded text-red-300 text-sm">
            {errorMessage}
          </div>
        )}

        {/* Progress display */}
        {(isInstalling || installStatus === "complete") && (
          <ProgressDisplay
            messages={progressMessages}
            percent={progressPercent}
            stage={currentStage}
            isComplete={installStatus === "complete"}
          />
        )}
      </div>

      {/* Existing folder dialog */}
      {showFolderDialog && (
        <ExistingFolderDialog
          folderName={packTarget ? `${packTarget.base} (texture pack)` : TARGET_FOLDER}
          onBackup={handleBackup}
          onDelete={handleDelete}
          onCancel={handleCancel}
        />
      )}
    </>
  );
}

export default InstallTab;
