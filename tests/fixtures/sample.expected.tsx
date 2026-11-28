import { useEffect, useState } from 'react';
import { api } from './api';

type Props = { id: string; tags: string[] };

export function Widget(
  {
    id,
    tags,
  }: Props,
) {
  const [
    data,
    setData,
  ] = useState<any>(null);

  const opts = {
    method: 'GET',
    headers: {
      a: 1,
      b: 2,
    },
  };

  const list = [
    1,
    2,
    3,
  ];

  const name = 'x';
  const count = 2;

  useEffect(() => {
    const url = `/x/${id}`;

    api.get(url, opts).then(setData);
  }, [id]);

  if (!data) return null;

  for (const t of tags) {
    console.log(t);
  }

  const total = list.reduce((a, b) => a + b, 0);

  return (
    <div>
      {total}
    </div>
  );
}
