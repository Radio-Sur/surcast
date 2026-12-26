import UploadFile from "@mui/icons-material/UploadFile";
import Button, { type ButtonProps } from "@mui/material/Button";
import { useRef } from "react";

/** Lets the user choose one file. The same one can be chosen again. */
export function FileButton({
  accept,
  onFile,
  children,
  ...props
}: { accept?: string; onFile: (file: File) => void } & Pick<ButtonProps, "children" | "disabled" | "variant">) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <Button startIcon={<UploadFile />} onClick={() => input.current?.click()} {...props}>
        {children}
      </Button>
      <input
        ref={input}
        type="file"
        accept={accept}
        hidden
        onChange={(event) => {
          const file = event.target.files?.[0];
          event.target.value = "";
          if (file) onFile(file);
        }}
      />
    </>
  );
}
