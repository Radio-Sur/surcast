import { useTranslation } from "react-i18next";
import type { AzuracastPlaylist } from "@/types/azuracast";
import { CheckList } from "./check-list";
import { isImportable } from "./selection";

export function PlaylistFields({
  playlists,
  chosen,
  disabled,
  onChange,
}: {
  playlists: AzuracastPlaylist[];
  chosen: ReadonlySet<number>;
  disabled: boolean;
  onChange: (chosen: ReadonlySet<number>) => void;
}) {
  const { t } = useTranslation("azuracast-selection");

  const chips = ({ kind, scheduled, enabled }: AzuracastPlaylist) => [
    ...(kind === "jingles" || kind === "group" ? [t(`kind_${kind}`)] : []),
    ...(scheduled ? [t("playlist_scheduled")] : []),
    ...(enabled ? [] : [t("playlist_off")]),
  ];

  const hint = ({ kind, items }: AzuracastPlaylist) => {
    switch (kind) {
      case "songs":
        return t("songs", { count: items });
      case "jingles":
        return t("jingles", { count: items });
      case "group":
        return t("playlists", { count: items });
      case "remote":
        return t("playlist_remote");
      case "requests":
        return t("playlist_requests");
    }
  };

  return (
    <CheckList
      title={t("playlists_title")}
      help={playlists.some(({ kind }) => kind === "group") ? t("playlists_group_hint") : undefined}
      items={playlists.map((playlist) => ({
        key: playlist.id,
        label: playlist.name,
        hint: hint(playlist),
        chips: chips(playlist),
        locked: !isImportable(playlist),
      }))}
      chosen={chosen}
      disabled={disabled}
      onChange={onChange}
    />
  );
}
