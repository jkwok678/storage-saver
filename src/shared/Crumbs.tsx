import { breadcrumbs } from "./format";

type Props = { path: string; onNavigate: (path: string) => void };

export function Crumbs({ path, onNavigate }: Props) {
  const items = breadcrumbs(path);
  return (
    <nav className="crumbs" aria-label="Folder">
      {items.map((crumb, index) => (
        <span key={crumb.path} className="crumb">
          {index > 0 && <span className="sep">/</span>}
          {index === items.length - 1 ? (
            <span className="current">{crumb.label}</span>
          ) : (
            <button type="button" onClick={() => onNavigate(crumb.path)}>
              {crumb.label}
            </button>
          )}
        </span>
      ))}
    </nav>
  );
}
