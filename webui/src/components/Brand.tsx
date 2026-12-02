export function Brand() {
  return (
    <div className="brand">
      <span className="brand__mark" aria-hidden="true"><img src="/app-icon.png" alt="" width={36} height={36} /></span>
      <span className="brand__wordmark">
        <strong>PR Desk</strong>
        <small>Review workbench</small>
      </span>
    </div>
  );
}
