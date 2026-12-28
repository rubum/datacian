import type { Snippet } from '@/types';

export const SNIPPETS: Snippet[] = [
  {
    id: 's-sample',
    title: 'Sample the catch log',
    description: 'Read the most recent 15 catch records.',
    category: 'basics',
    sql: `SELECT id, species_id, reef_id, caught_on, weight_kg, price_per_kg
FROM catches
ORDER BY caught_on DESC
LIMIT 15;`,
  },
  {
    id: 's-count',
    title: 'Row counts per table',
    description: 'Overview of how many rows each table holds.',
    category: 'basics',
    sql: `SELECT region, COUNT(*) AS reefs, ROUND(AVG(depth_m), 1) AS avg_depth
FROM reefs
GROUP BY region
ORDER BY reefs DESC;`,
  },
  {
    id: 's-filter',
    title: 'Filter with predicates',
    description: 'Combine comparison, LIKE, IN and BETWEEN filters.',
    category: 'filter',
    sql: `SELECT common_name, latin_name, size_cm
FROM species
WHERE group_name IN ('lobster', 'crab')
  AND size_cm BETWEEN 20 AND 70
  AND common_name LIKE '%crab%'
ORDER BY size_cm DESC;`,
  },
  {
    id: 's-top',
    title: 'Highest value catches',
    description: 'Sort by a computed expression and take the top ten.',
    category: 'filter',
    sql: `SELECT c.id, s.common_name, c.weight_kg, c.price_per_kg,
       ROUND(c.weight_kg * c.price_per_kg, 2) AS value
FROM catches c
JOIN species s ON c.species_id = s.id
ORDER BY value DESC
LIMIT 10;`,
  },
  {
    id: 's-agg',
    title: 'Totals and averages',
    description: 'Single-group aggregate over the whole table.',
    category: 'aggregate',
    sql: `SELECT COUNT(*) AS hauls,
       ROUND(SUM(weight_kg), 1) AS total_kg,
       ROUND(AVG(weight_kg), 2) AS avg_kg,
       ROUND(MIN(price_per_kg), 2) AS min_price,
       ROUND(MAX(price_per_kg), 2) AS max_price
FROM catches;`,
  },
  {
    id: 's-group',
    title: 'Group and filter groups',
    description: 'GROUP BY with HAVING over aggregated values.',
    category: 'aggregate',
    sql: `SELECT group_name, COUNT(*) AS species_count, ROUND(AVG(size_cm), 1) AS avg_size
FROM species
GROUP BY group_name
HAVING COUNT(*) >= 2
ORDER BY species_count DESC, avg_size DESC;`,
  },
  {
    id: 's-join',
    title: 'Join catches to species',
    description: 'INNER JOIN with qualified column names.',
    category: 'joins',
    sql: `SELECT s.common_name, r.name AS reef, c.caught_on, c.weight_kg
FROM catches c
JOIN species s ON c.species_id = s.id
JOIN reefs r ON c.reef_id = r.id
ORDER BY c.weight_kg DESC
LIMIT 20;`,
  },
  {
    id: 's-left-join',
    title: 'Every species including those never caught',
    description: 'LEFT JOIN keeps species with zero matching catches.',
    category: 'joins',
    sql: `SELECT s.common_name, COUNT(c.id) AS catch_count
FROM species s
LEFT JOIN catches c ON c.species_id = s.id
GROUP BY s.common_name
ORDER BY catch_count ASC;`,
  },
  {
    id: 's-revenue-by-reef',
    title: 'Revenue per reef',
    description: 'Join, aggregate and sort in one pass.',
    category: 'joins',
    sql: `SELECT r.name AS reef, r.region,
       COUNT(c.id) AS hauls,
       ROUND(SUM(c.weight_kg * c.price_per_kg), 2) AS revenue
FROM reefs r
JOIN catches c ON c.reef_id = r.id
GROUP BY r.name, r.region
ORDER BY revenue DESC;`,
  },
  {
    id: 's-schema',
    title: 'Inspect the schema',
    description: 'List tables, then describe the catches table.',
    category: 'schema',
    sql: `SHOW TABLES;
DESCRIBE catches;`,
  },
  {
    id: 's-explain',
    title: 'Explain a query',
    description: 'See the plan the engine intends to use.',
    category: 'schema',
    sql: `EXPLAIN SELECT s.common_name, COUNT(*) AS n
FROM catches c
JOIN species s ON c.species_id = s.id
WHERE c.weight_kg > 20
GROUP BY s.common_name;`,
  },
  {
    id: 's-ddl',
    title: 'Create your own table',
    description: 'DDL with constraints and defaults.',
    category: 'schema',
    sql: `CREATE TABLE IF NOT EXISTS watchlist (
  id INT PRIMARY KEY,
  species TEXT NOT NULL,
  target_price REAL DEFAULT 0,
  active BOOL DEFAULT TRUE
);

INSERT INTO watchlist (id, species, target_price)
VALUES (1, 'King Crab', 55.5), (2, 'Mantis Shrimp', 22.0);

SELECT * FROM watchlist;`,
  },
  {
    id: 's-mutate',
    title: 'Update and delete safely',
    description: 'Mutations return the number of rows affected. Self-contained and re-runnable.',
    category: 'advanced',
    sql: `DROP TABLE IF EXISTS catch_notes;

CREATE TABLE catch_notes (
  id INT PRIMARY KEY,
  note TEXT NOT NULL,
  resolved BOOL DEFAULT FALSE
);

INSERT INTO catch_notes (id, note)
VALUES (1, 'Check trap 14'), (2, 'Resample salinity');

UPDATE catch_notes SET resolved = TRUE WHERE id = 1;
DELETE FROM catch_notes WHERE id = 2;

SELECT * FROM catch_notes;`,
  },
  {
    id: 's-distinct',
    title: 'Distinct values',
    description: 'DISTINCT over a projection.',
    category: 'advanced',
    sql: `SELECT DISTINCT group_name FROM species ORDER BY group_name;`,
  },
];

export interface DocSection {
  title: string;
  body: string[];
  example?: string;
}

export const DOC_SECTIONS: DocSection[] = [
  {
    title: 'Reading data',
    body: [
      'SELECT projects expressions from one or more tables. FROM names the table and an optional alias.',
      'WHERE keeps rows where the predicate is true. NULL comparisons yield NULL, never true.',
      'ORDER BY accepts a column, an output alias, a 1-based ordinal or any expression. NULLs sort last.',
      'LIMIT and OFFSET slice the result after sorting. DISTINCT removes duplicate projected rows.',
    ],
    example: "SELECT common_name, size_cm FROM species WHERE protected = FALSE ORDER BY size_cm DESC LIMIT 5;",
  },
  {
    title: 'Grouping and aggregates',
    body: [
      'Supported aggregates: COUNT, SUM, AVG, MIN and MAX.',
      'Grouping happens when GROUP BY is present or any aggregate appears in the projection.',
      'HAVING filters groups after aggregation, using the same expression grammar as WHERE.',
    ],
    example: 'SELECT group_name, COUNT(*) AS n FROM species GROUP BY group_name HAVING COUNT(*) > 2;',
  },
  {
    title: 'Joins',
    body: [
      'INNER JOIN and LEFT JOIN are supported. JOIN is an alias for INNER JOIN.',
      'Qualify columns as alias.column when a name exists on both sides.',
      'LEFT JOIN keeps unmatched left rows and fills right-side columns with NULL.',
    ],
    example: 'SELECT s.common_name, c.weight_kg FROM species s LEFT JOIN catches c ON c.species_id = s.id;',
  },
  {
    title: 'Writing data',
    body: [
      'INSERT INTO accepts an optional column list and one or more VALUES tuples.',
      'UPDATE and DELETE accept an optional WHERE clause. Without it the statement affects the whole table.',
      'Column types are INT, REAL, TEXT and BOOL. Constraints: PRIMARY KEY, NOT NULL, UNIQUE, DEFAULT.',
      'Single-quoted strings escape an embedded quote by doubling it.',
    ],
    example: "INSERT INTO reefs (id, name, region) VALUES (9, 'Tide Pool', 'Pacific');",
  },
  {
    title: 'Expressions and operators',
    body: [
      'Arithmetic: + - * / %. String concatenation uses ||.',
      'Comparison: = != <> < <= > >=. Pattern matching uses LIKE with % and _ wildcards.',
      'Membership: IN (list) and BETWEEN low AND high. Null checks: IS NULL and IS NOT NULL.',
      'Boolean logic: AND, OR, NOT with three-valued NULL semantics.',
    ],
  },
];
