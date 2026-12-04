import type { ReactNode } from 'react';
import { ArrowUpRight } from 'lucide-react';
import { Button } from './ui';

/** Placeholder for an input mode that is planned but not built yet. */
export function ComingSoonPage(props: { icon: ReactNode; title: string; description: string; onOpenRoadmap: () => void }) {
  return (
    <div className="coming-soon">
      <span className="coming-soon__icon" aria-hidden="true">{props.icon}</span>
      <span className="coming-soon__tag">即将推出</span>
      <h2 className="coming-soon__title">{props.title}</h2>
      <p className="coming-soon__description">{props.description}</p>
      <Button onClick={props.onOpenRoadmap}>
        查看开发规划
        <ArrowUpRight aria-hidden="true" />
      </Button>
    </div>
  );
}
