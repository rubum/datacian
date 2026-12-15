import type { PlanViewProps } from '@/types';
import { formatMs } from '@/utils/format';

export function PlanView({ plan, elapsedMs }: PlanViewProps) {
  if (!plan.length) {
    return <div className="empty-state">No plan recorded for this statement.</div>;
  }

  return (
    <div className="plan-view">
      <div className="plan-steps">
        {plan.map((step, i) => (
          <div className="plan-step" key={`${i}-${step}`}>
            <span className="plan-step-index">{i + 1}</span>
            <span className="plan-step-text mono">{step}</span>
          </div>
        ))}
      </div>
      <div className="plan-foot mono">
        {plan.length} operator{plan.length === 1 ? '' : 's'} · {formatMs(elapsedMs)}
      </div>
    </div>
  );
}

export default PlanView;
