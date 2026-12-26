
/*-
 * Copyright (c) 1992, 1993, 1994
 *	The Regents of the University of California.  All rights reserved.
 *
 * This code is derived from software contributed to Berkeley by
 * Henry Spencer.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 * 3. Neither the name of the University nor the names of its contributors
 *    may be used to endorse or promote products derived from this software
 *    without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 *
 *	@(#)regcomp.c	8.5 (Berkeley) 3/20/94
 */

/*-
 * Copyright (c) 1992, 1993, 1994 Henry Spencer.
 *
 * This code is derived from software contributed to Berkeley by
 * Henry Spencer.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 * 3. All advertising materials mentioning features or use of this software
 *    must display the following acknowledgement:
 *	This product includes software developed by the University of
 *	California, Berkeley and its contributors.
 * 4. Neither the name of the University nor the names of its contributors
 *    may be used to endorse or promote products derived from this software
 *    without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 *
 *	@(#)regcomp.c	8.5 (Berkeley) 3/20/94
 */

#include <sys/cdefs.h>
#if defined(LIBC_SCCS) && !defined(lint)
#if 0
static char sccsid[] = "@(#)regcomp.c	8.5 (Berkeley) 3/20/94";
#else
__RCSID("$NetBSD: regcomp.c,v 1.38 2019/02/07 22:22:31 christos Exp $");
#endif
#endif

#include "namespace.h"
#include <sys/types.h>

#include <assert.h>
#include <ctype.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <regex.h>

#ifdef __weak_alias
__weak_alias(regcomp,_regcomp)
#endif

#include "utils.h"
#include "regex2.h"

#include "cclass.h"
#include "cname.h"

struct parse {
	const char *next;
	const char *end;
	int error;
	sop *strip;
	sopno ssize;
	sopno slen;
	size_t ncsalloc;
	struct re_guts *g;
#	define	NPAREN	10
	sopno pbegin[NPAREN];
	sopno pend[NPAREN];
};

#ifdef __cplusplus
extern "C" {
#endif

static void p_ere(struct parse *p, int stop, size_t reclimit);
static void p_ere_exp(struct parse *p, size_t reclimit);
static void p_str(struct parse *p);
static void p_bre(struct parse *p, int end1, int end2, size_t reclimit);
static int p_simp_re(struct parse *p, int starordinary, size_t reclimit);
static int p_count(struct parse *p);
static void p_bracket(struct parse *p);
static void p_b_term(struct parse *p, cset *cs);
static void p_b_cclass(struct parse *p, cset *cs);
static void p_b_eclass(struct parse *p, cset *cs);
static char p_b_symbol(struct parse *p);
static char p_b_coll_elem(struct parse *p, int endc);
static int othercase(int ch);
static void bothcases(struct parse *p, int ch);
static void ordinary(struct parse *p, int ch);
static void nonnewline(struct parse *p);
static void repeat(struct parse *p, sopno start, int from, int to, size_t reclimit);
static int seterr(struct parse *p, int e);
static cset *allocset(struct parse *p);
static void freeset(struct parse *p, cset *cs);
static sopno freezeset(struct parse *p, cset *cs);
static int firstch(struct parse *p, cset *cs);
static int nch(struct parse *p, cset *cs);
static void mcadd(struct parse *p, cset *cs, const char *cp);
#if 0
static void mcsub(cset *cs, char *cp);
static int mcin(cset *cs, char *cp);
static char *mcfind(cset *cs, char *cp);
#endif
static void mcinvert(struct parse *p, cset *cs);
static void mccase(struct parse *p, cset *cs);
static int isinsets(struct re_guts *g, int c);
static int samesets(struct re_guts *g, int c1, int c2);
static void categorize(struct parse *p, struct re_guts *g);
static sopno dupl(struct parse *p, sopno start, sopno finish);
static void doemit(struct parse *p, sop op, sopno opnd);
static void doinsert(struct parse *p, sop op, sopno opnd, sopno pos);
static void dofwd(struct parse *p, sopno pos, sopno value);
static int enlarge(struct parse *p, sopno size);
static void stripsnug(struct parse *p, struct re_guts *g);
static void findmust(struct parse *p, struct re_guts *g);
static sopno pluscount(struct parse *p, struct re_guts *g);

#ifdef __cplusplus
}
#endif

static char nuls[10];

#define	PEEK()	(*p->next)
#define	PEEK2()	(*(p->next+1))
#define	MORE()	(p->next < p->end)
#define	MORE2()	(p->next+1 < p->end)
#define	SEE(c)	(MORE() && PEEK() == (c))
#define	SEETWO(a, b)	(MORE() && MORE2() && PEEK() == (a) && PEEK2() == (b))
#define	EAT(c)	((SEE(c)) ? (NEXT(), 1) : 0)
#define	EATTWO(a, b)	((SEETWO(a, b)) ? (NEXT2(), 1) : 0)
#define	NEXT()	(p->next++)
#define	NEXT2()	(p->next += 2)
#define	NEXTn(n)	(p->next += (n))
#define	GETNEXT()	(*p->next++)
#define	SETERROR(e)	seterr(p, (e))
#define	REQUIRE(co, e)	(void) ((co) || SETERROR(e))
#define	MUSTSEE(c, e)	(REQUIRE(MORE() && PEEK() == (c), e))
#define	MUSTEAT(c, e)	(void) (REQUIRE(MORE() && GETNEXT() == (c), e))
#define	MUSTNOTSEE(c, e)	(REQUIRE(!MORE() || PEEK() != (c), e))
#define	EMIT(op, sopnd)	doemit(p, (sop)(op), sopnd)
#define	INSERT(op, pos)	doinsert(p, (sop)(op), HERE()-(pos)+1, pos)
#define	AHEAD(pos)		dofwd(p, pos, HERE()-(pos))
#define	ASTERN(sop, pos)	EMIT(sop, HERE()-pos)
#define	HERE()		(p->slen)
#define	THERE()		(p->slen - 1)
#define	THERETHERE()	(p->slen - 2)
#define	DROP(n)	(p->slen -= (n))

#ifndef NDEBUG
static int never = 0;
#else
#define	never	0
#endif

#define	MEMLIMIT	0x8000000
#define MEMSIZE(p) \
	((p)->ncsalloc / CHAR_BIT * (p)->g->csetsize + \
	(p)->ncsalloc * sizeof(cset) + \
	(p)->ssize * sizeof(sop))
#define	RECLIMIT	256

int
regcomp(
    regex_t *preg,
    const char *pattern,
    int cflags)
{
	struct parse pa;
	struct re_guts *g;
	struct parse *p = &pa;
	int i;
	size_t len;
#ifdef REDEBUG
#	define	GOODFLAGS(f)	(f)
#else
#	define	GOODFLAGS(f)	((f)&~REG_DUMP)
#endif

	_DIAGASSERT(preg != NULL);
	_DIAGASSERT(pattern != NULL);

	cflags = GOODFLAGS(cflags);
	if ((cflags&REG_EXTENDED) && (cflags&REG_NOSPEC))
		return(REG_INVARG);

	if (cflags&REG_PEND) {
		if (preg->re_endp < pattern)
			return(REG_INVARG);
		len = preg->re_endp - pattern;
	} else
		len = strlen(pattern);

	g = malloc(sizeof(struct re_guts) + (NC - 1) * sizeof(cat_t));
	if (g == NULL)
		return(REG_ESPACE);
	p->ssize = len/(size_t)2*(size_t)3 + (size_t)1;
	p->strip = calloc(p->ssize, sizeof(sop));
	p->slen = 0;
	if (p->strip == NULL) {
		free(g);
		return(REG_ESPACE);
	}

	p->g = g;
	p->next = pattern;
	p->end = p->next + len;
	p->error = 0;
	p->ncsalloc = 0;
	for (i = 0; i < NPAREN; i++) {
		p->pbegin[i] = 0;
		p->pend[i] = 0;
	}
	g->csetsize = NC;
	g->sets = NULL;
	g->setbits = NULL;
	g->ncsets = 0;
	g->cflags = cflags;
	g->iflags = 0;
	g->nbol = 0;
	g->neol = 0;
	g->must = NULL;
	g->mlen = 0;
	g->nsub = 0;
	g->ncategories = 1;
	g->categories = &g->catspace[-(CHAR_MIN)];
	(void) memset((char *)g->catspace, 0, NC*sizeof(cat_t));
	g->backrefs = 0;

	EMIT(OEND, 0);
	g->firststate = THERE();
	if (cflags&REG_EXTENDED)
		p_ere(p, OUT, 0);
	else if (cflags&REG_NOSPEC)
		p_str(p);
	else
		p_bre(p, OUT, OUT, 0);
	EMIT(OEND, 0);
	g->laststate = THERE();

	categorize(p, g);
	stripsnug(p, g);
	findmust(p, g);
	g->nplus = pluscount(p, g);
	g->magic = MAGIC2;
	preg->re_nsub = g->nsub;
	preg->re_g = g;
	preg->re_magic = MAGIC1;
#ifndef REDEBUG
	if (g->iflags&BAD)
		SETERROR(REG_ASSERT);
#endif

	if (p->error != 0)
		regfree(preg);
	return(p->error);
}

static void
p_ere(
    struct parse *p,
    int stop,
    size_t reclimit)
{
	char c;
	sopno prevback = 0;
	sopno prevfwd = 0;
	sopno conc;
	int first = 1;

	_DIAGASSERT(p != NULL);

	if (reclimit++ > RECLIMIT || p->error == REG_ESPACE) {
		p->error = REG_ESPACE;
		return;
	}

	for (;;) {
		conc = HERE();
		while (MORE() && (c = PEEK()) != '|' && c != stop)
			p_ere_exp(p, reclimit);
		REQUIRE(HERE() != conc, REG_EMPTY);

		if (!EAT('|'))
			break;

		if (first) {
			INSERT(OCH_, conc);
			prevfwd = conc;
			prevback = conc;
			first = 0;
		}
		ASTERN(OOR1, prevback);
		prevback = THERE();
		AHEAD(prevfwd);
		prevfwd = HERE();
		EMIT(OOR2, 0);
	}

	if (!first) {
		AHEAD(prevfwd);
		ASTERN(O_CH, prevback);
	}

	assert(!MORE() || SEE(stop));
}

static void
p_ere_exp(
    struct parse *p,
    size_t reclimit)
{
	char c;
	sopno pos;
	int count;
	int count2;
	sopno subno;
	int wascaret = 0;

	_DIAGASSERT(p != NULL);

	assert(MORE());
	c = GETNEXT();

	pos = HERE();
	switch (c) {
	case '(':
		REQUIRE(MORE(), REG_EPAREN);
		p->g->nsub++;
		subno = p->g->nsub;
		if (subno < NPAREN)
			p->pbegin[subno] = HERE();
		EMIT(OLPAREN, subno);
		if (!SEE(')'))
			p_ere(p, ')', reclimit);
		if (subno < NPAREN) {
			p->pend[subno] = HERE();
			assert(p->pend[subno] != 0);
		}
		EMIT(ORPAREN, subno);
		MUSTEAT(')', REG_EPAREN);
		break;
#ifndef POSIX_MISTAKE
	case ')':
		SETERROR(REG_EPAREN);
		break;
#endif
	case '^':
		EMIT(OBOL, 0);
		p->g->iflags |= USEBOL;
		p->g->nbol++;
		wascaret = 1;
		break;
	case '$':
		EMIT(OEOL, 0);
		p->g->iflags |= USEEOL;
		p->g->neol++;
		break;
	case '|':
		SETERROR(REG_EMPTY);
		break;
	case '*':
	case '+':
	case '?':
		SETERROR(REG_BADRPT);
		break;
	case '.':
		if (p->g->cflags&REG_NEWLINE)
			nonnewline(p);
		else
			EMIT(OANY, 0);
		break;
	case '[':
		p_bracket(p);
		break;
	case '\\':
		REQUIRE(MORE(), REG_EESCAPE);
		c = GETNEXT();
		ordinary(p, c);
		break;
	case '{':
		REQUIRE(!MORE() || !isdigit((unsigned char)PEEK()), REG_BADRPT);
	default:
		if (p->error != 0)
			return;
		ordinary(p, c);
		break;
	}

	if (!MORE())
		return;
	c = PEEK();
	if (!( c == '*' || c == '+' || c == '?' ||
	    (c == '{' && MORE2() && isdigit((unsigned char)PEEK2())) ))
		return;
	NEXT();

	REQUIRE(!wascaret, REG_BADRPT);
	switch (c) {
	case '*':
		INSERT(OPLUS_, pos);
		ASTERN(O_PLUS, pos);
		INSERT(OQUEST_, pos);
		ASTERN(O_QUEST, pos);
		break;
	case '+':
		INSERT(OPLUS_, pos);
		ASTERN(O_PLUS, pos);
		break;
	case '?':
		INSERT(OCH_, pos);
		ASTERN(OOR1, pos);
		AHEAD(pos);
		EMIT(OOR2, 0);
		AHEAD(THERE());
		ASTERN(O_CH, THERETHERE());
		break;
	case '{':
		count = p_count(p);
		if (EAT(',')) {
			if (isdigit((unsigned char)PEEK())) {
				count2 = p_count(p);
				REQUIRE(count <= count2, REG_BADBR);
			} else
				count2 = INFINITY;
		} else
			count2 = count;
		repeat(p, pos, count, count2, 0);
		if (!EAT('}')) {
			while (MORE() && PEEK() != '}')
				NEXT();
			REQUIRE(MORE(), REG_EBRACE);
			SETERROR(REG_BADBR);
		}
		break;
	}

	if (!MORE())
		return;
	c = PEEK();
	if (!( c == '*' || c == '+' || c == '?' ||
	    (c == '{' && MORE2() && isdigit((unsigned char)PEEK2())) ) )
		return;
	SETERROR(REG_BADRPT);
}

static void
p_str(
    struct parse *p)
{

	_DIAGASSERT(p != NULL);

	REQUIRE(MORE(), REG_EMPTY);
	while (MORE())
		ordinary(p, GETNEXT());
}

static void
p_bre(
    struct parse *p,
    int end1,
    int end2,
    size_t reclimit)
{
	sopno start;
	int first = 1;
	int wasdollar = 0;

	_DIAGASSERT(p != NULL);

	if (reclimit++ > RECLIMIT || p->error == REG_ESPACE) {
		p->error = REG_ESPACE;
		return;
	}

	start = HERE();

	if (EAT('^')) {
		EMIT(OBOL, 0);
		p->g->iflags |= USEBOL;
		p->g->nbol++;
	}
	while (MORE() && !SEETWO(end1, end2)) {
		wasdollar = p_simp_re(p, first, reclimit);
		first = 0;
	}
	if (wasdollar) {
		DROP(1);
		EMIT(OEOL, 0);
		p->g->iflags |= USEEOL;
		p->g->neol++;
	}

	REQUIRE(HERE() != start, REG_EMPTY);
}

static int
p_simp_re(
    struct parse *p,
    int starordinary,
    size_t reclimit)
{
	int c;
	int count;
	int count2;
	sopno pos, i;
	sopno subno;
#	define	BACKSL	(1<<CHAR_BIT)

	_DIAGASSERT(p != NULL);

	pos = HERE();

	assert(MORE());
	c = GETNEXT();
	if (c == '\\') {
		REQUIRE(MORE(), REG_EESCAPE);
		c = BACKSL | (unsigned char)GETNEXT();
	}
	switch (c) {
	case '.':
		if (p->g->cflags&REG_NEWLINE)
			nonnewline(p);
		else
			EMIT(OANY, 0);
		break;
	case '[':
		p_bracket(p);
		break;
	case BACKSL|'{':
		SETERROR(REG_BADRPT);
		break;
	case BACKSL|'(':
		p->g->nsub++;
		subno = p->g->nsub;
		if (subno < NPAREN)
			p->pbegin[subno] = HERE();
		EMIT(OLPAREN, subno);
		if (MORE() && !SEETWO('\\', ')'))
			p_bre(p, '\\', ')', reclimit);
		if (subno < NPAREN) {
			p->pend[subno] = HERE();
			assert(p->pend[subno] != 0);
		}
		EMIT(ORPAREN, subno);
		REQUIRE(EATTWO('\\', ')'), REG_EPAREN);
		break;
	case BACKSL|')':
	case BACKSL|'}':
		SETERROR(REG_EPAREN);
		break;
	case BACKSL|'1':
	case BACKSL|'2':
	case BACKSL|'3':
	case BACKSL|'4':
	case BACKSL|'5':
	case BACKSL|'6':
	case BACKSL|'7':
	case BACKSL|'8':
	case BACKSL|'9':
		i = (c&~BACKSL) - '0';
		assert(i < NPAREN);
		if (p->pend[i] != 0) {
			assert(i <= p->g->nsub);
			EMIT(OBACK_, i);
			assert(p->pbegin[i] != 0);
			assert(OP(p->strip[p->pbegin[i]]) == OLPAREN);
			assert(OP(p->strip[p->pend[i]]) == ORPAREN);
			(void) dupl(p, p->pbegin[i]+1, p->pend[i]);
			EMIT(O_BACK, i);
		} else
			SETERROR(REG_ESUBREG);
		p->g->backrefs = 1;
		break;
	case '*':
		REQUIRE(starordinary, REG_BADRPT);
	default:
		if (p->error != 0)
			return(0);
		ordinary(p, c &~ BACKSL);
		break;
	}

	if (EAT('*')) {
		INSERT(OPLUS_, pos);
		ASTERN(O_PLUS, pos);
		INSERT(OQUEST_, pos);
		ASTERN(O_QUEST, pos);
	} else if (EATTWO('\\', '{')) {
		count = p_count(p);
		if (EAT(',')) {
			if (MORE() && isdigit((unsigned char)PEEK())) {
				count2 = p_count(p);
				REQUIRE(count <= count2, REG_BADBR);
			} else
				count2 = INFINITY;
		} else
			count2 = count;
		repeat(p, pos, count, count2, 0);
		if (!EATTWO('\\', '}')) {
			while (MORE() && !SEETWO('\\', '}'))
				NEXT();
			REQUIRE(MORE(), REG_EBRACE);
			SETERROR(REG_BADBR);
		}
	} else if (c == (unsigned char)'$')
		return(1);

	return(0);
}

static int
p_count(
    struct parse *p)
{
	int count = 0;
	int ndigits = 0;

	_DIAGASSERT(p != NULL);

	while (MORE() && isdigit((unsigned char)PEEK()) && count <= DUPMAX) {
		count = count*10 + (GETNEXT() - '0');
		ndigits++;
	}

	REQUIRE(ndigits > 0 && count <= DUPMAX, REG_BADBR);
	return(count);
}

static void
p_bracket(
    struct parse *p)
{
	cset *cs;
	int invert = 0;
	_DIAGASSERT(p != NULL);

	cs = allocset(p);
	if (cs == NULL)
		return;

	if (p->next + 5 < p->end && strncmp(p->next, "[:<:]]",
					    (size_t)6) == 0) {
		EMIT(OBOW, 0);
		NEXTn(6);
		return;
	}
	if (p->next + 5 < p->end && strncmp(p->next, "[:>:]]",
					    (size_t)6) == 0) {
		EMIT(OEOW, 0);
		NEXTn(6);
		return;
	}

	if (EAT('^'))
		invert++;
	if (EAT(']'))
		CHadd(cs, ']');
	else if (EAT('-'))
		CHadd(cs, '-');
	while (MORE() && PEEK() != ']' && !SEETWO('-', ']'))
		p_b_term(p, cs);
	if (EAT('-'))
		CHadd(cs, '-');
	MUSTEAT(']', REG_EBRACK);

	if (p->error != 0)
		return;

	if (p->g->cflags&REG_ICASE) {
		ssize_t i;
		int ci;

		for (i = p->g->csetsize - 1; i >= 0; i--)
			if (CHIN(cs, i) && isalpha(i)) {
				ci = othercase((int)i);
				if (ci != i)
					CHadd(cs, ci);
			}
		if (cs->multis != NULL)
			mccase(p, cs);
	}
	if (invert) {
		ssize_t i;

		for (i = p->g->csetsize - 1; i >= 0; i--)
			if (CHIN(cs, i))
				CHsub(cs, (int)i);
			else
				CHadd(cs, (int)i);
		if (p->g->cflags&REG_NEWLINE)
			CHsub(cs, '\n');
		if (cs->multis != NULL)
			mcinvert(p, cs);
	}

	assert(cs->multis == NULL);

	if (nch(p, cs) == 1) {
		ordinary(p, firstch(p, cs));
		freeset(p, cs);
	} else
		EMIT(OANYOF, freezeset(p, cs));
}

static void
p_b_term(
    struct parse *p,
    cset *cs)
{
	char c;
	char start, finish;
	int i;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	switch ((MORE()) ? PEEK() : '\0') {
	case '[':
		c = (MORE2()) ? PEEK2() : '\0';
		break;

	case '-':
		SETERROR(REG_ERANGE);
		return;

	default:
		c = '\0';
		break;
	}

	switch (c) {
	case ':':
		NEXT2();
		REQUIRE(MORE(), REG_EBRACK);
		c = PEEK();
		REQUIRE(c != '-' && c != ']', REG_ECTYPE);
		p_b_cclass(p, cs);
		REQUIRE(MORE(), REG_EBRACK);
		REQUIRE(EATTWO(':', ']'), REG_ECTYPE);
		break;
	case '=':
		NEXT2();
		REQUIRE(MORE(), REG_EBRACK);
		c = PEEK();
		REQUIRE(c != '-' && c != ']', REG_ECOLLATE);
		p_b_eclass(p, cs);
		REQUIRE(MORE(), REG_EBRACK);
		REQUIRE(EATTWO('=', ']'), REG_ECOLLATE);
		break;
	default:
		start = p_b_symbol(p);
		if (SEE('-') && MORE2() && PEEK2() != ']') {
			NEXT();
			if (EAT('-'))
				finish = '-';
			else
				finish = p_b_symbol(p);
		} else
			finish = start;
		REQUIRE(start <= finish, REG_ERANGE);
		for (i = start; i <= finish; i++)
			CHadd(cs, i);
		break;
	}
}

static void
p_b_cclass(
    struct parse *p,
    cset *cs)
{
	const char *sp;
	const struct cclass *cp;
	size_t len;
	const char *u;
	char c;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	sp = p->next;

	while (MORE() && isalpha((unsigned char)PEEK()))
		NEXT();
	len = p->next - sp;
	for (cp = cclasses; cp->name != NULL; cp++)
		if (strncmp(cp->name, sp, len) == 0 && cp->name[len] == '\0')
			break;
	if (cp->name == NULL) {
		SETERROR(REG_ECTYPE);
		return;
	}

	u = cp->chars;
	while ((c = *u++) != '\0')
		CHadd(cs, c);
	for (u = cp->multis; *u != '\0'; u += strlen(u) + 1)
		MCadd(p, cs, u);
}

static void
p_b_eclass(
    struct parse *p,
    cset *cs)
{
	char c;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	c = p_b_coll_elem(p, '=');
	CHadd(cs, c);
}

static char
p_b_symbol(
    struct parse *p)
{
	char value;

	_DIAGASSERT(p != NULL);

	REQUIRE(MORE(), REG_EBRACK);
	if (!EATTWO('[', '.'))
		return(GETNEXT());

	value = p_b_coll_elem(p, '.');
	REQUIRE(EATTWO('.', ']'), REG_ECOLLATE);
	return(value);
}

static char
p_b_coll_elem(
    struct parse *p,
    int endc)
{
	const char *sp;
	const struct cname *cp;
	size_t len;

	_DIAGASSERT(p != NULL);

	sp = p->next;

	while (MORE() && !SEETWO(endc, ']'))
		NEXT();
	if (!MORE()) {
		SETERROR(REG_EBRACK);
		return(0);
	}
	len = p->next - sp;
	for (cp = cnames; cp->name != NULL; cp++)
		if (strncmp(cp->name, sp, len) == 0 && strlen(cp->name) == len)
			return(cp->code);
	if (len == 1)
		return(*sp);
	SETERROR(REG_ECOLLATE);
	return(0);
}

static int
othercase(
    int ch)
{
	assert(isalpha(ch));
	if (isupper(ch))
		return(tolower(ch));
	else if (islower(ch))
		return(toupper(ch));
	else
		return(ch);
}

static void
bothcases(
    struct parse *p,
    int ch)
{
	const char *oldnext;
	const char *oldend;
	char bracket[3];

	_DIAGASSERT(p != NULL);

	oldnext = p->next;
	oldend = p->end;

	assert(othercase(ch) != ch);
	p->next = bracket;
	p->end = bracket+2;
	bracket[0] = ch;
	bracket[1] = ']';
	bracket[2] = '\0';
	p_bracket(p);
	assert(p->next == bracket+2);
	p->next = oldnext;
	p->end = oldend;
}

static void
ordinary(
    struct parse *p,
    int ch)
{
	cat_t *cap;
	unsigned char uc = (unsigned char)ch;

	_DIAGASSERT(p != NULL);

	cap = p->g->categories;
	if ((p->g->cflags & REG_ICASE) && isalpha(uc) && othercase(uc) != uc)
		bothcases(p, uc);
	else {
		EMIT(OCHAR, (sopno)uc);
		if (cap[uc] == 0) {
			_DIAGASSERT(__type_fit(unsigned char,
			    p->g->ncategories + 1));
			cap[uc] = (unsigned char)p->g->ncategories++;
		}
	}
}

static void
nonnewline(
    struct parse *p)
{
	const char *oldnext;
	const char *oldend;
	char bracket[4];

	_DIAGASSERT(p != NULL);

	oldnext = p->next;
	oldend = p->end;

	p->next = bracket;
	p->end = bracket+3;
	bracket[0] = '^';
	bracket[1] = '\n';
	bracket[2] = ']';
	bracket[3] = '\0';
	p_bracket(p);
	assert(p->next == bracket+3);
	p->next = oldnext;
	p->end = oldend;
}

static void
repeat(
    struct parse *p,
    sopno start,
    int from,
    int to,
    size_t reclimit)
{
	sopno finish;
#	define	N	2
#	define	INF	3
#	define	REP(f, t)	((f)*8 + (t))
#	define	MAP(n)	(((n) <= 1) ? (n) : ((n) == INFINITY) ? INF : N)
	sopno copy;

	_DIAGASSERT(p != NULL);

	if (reclimit++ > RECLIMIT) 
		p->error = REG_ESPACE;
	if (p->error)
		return;

	finish = HERE();

	assert(from <= to);

	switch (REP(MAP(from), MAP(to))) {
	case REP(0, 0):
		DROP(finish-start);
		break;
	case REP(0, 1):
	case REP(0, N):
	case REP(0, INF):
		INSERT(OCH_, start);
		repeat(p, start+1, 1, to, reclimit);
		ASTERN(OOR1, start);
		AHEAD(start);
		EMIT(OOR2, 0);
		AHEAD(THERE());
		ASTERN(O_CH, THERETHERE());
		break;
	case REP(1, 1):
		break;
	case REP(1, N):
		INSERT(OCH_, start);
		ASTERN(OOR1, start);
		AHEAD(start);
		EMIT(OOR2, 0);
		AHEAD(THERE());
		ASTERN(O_CH, THERETHERE());
		copy = dupl(p, start+1, finish+1);
		assert(copy == finish+4);
		repeat(p, copy, 1, to-1, reclimit);
		break;
	case REP(1, INF):
		INSERT(OPLUS_, start);
		ASTERN(O_PLUS, start);
		break;
	case REP(N, N):
		copy = dupl(p, start, finish);
		repeat(p, copy, from-1, to-1, reclimit);
		break;
	case REP(N, INF):
		copy = dupl(p, start, finish);
		repeat(p, copy, from-1, to, reclimit);
		break;
	default:
		SETERROR(REG_ASSERT);
		break;
	}
}

static int
seterr(
    struct parse *p,
    int e)
{

	_DIAGASSERT(p != NULL);

	if (p->error == 0)
		p->error = e;
	p->next = nuls;
	p->end = nuls;
	return(0);
}

static cset *
allocset(
    struct parse *p)
{
	size_t no;
	size_t nc;
	size_t nbytes;
	cset *cs;
	size_t css;
	size_t i;
	void *old_ptr;

	_DIAGASSERT(p != NULL);

	no = p->g->ncsets++;
	css = (size_t)p->g->csetsize;
	if (no >= p->ncsalloc) {
		p->ncsalloc += CHAR_BIT;
		nc = p->ncsalloc;
		assert(nc % CHAR_BIT == 0);
		nbytes = nc / CHAR_BIT * css;
		if (MEMSIZE(p) > MEMLIMIT)
			goto oomem;
		if (reallocarr(&p->g->sets, nc, sizeof(cset)))
			goto oomem;
		old_ptr = p->g->setbits;
		if (reallocarr(&p->g->setbits, nc / CHAR_BIT, css)) {
			free(old_ptr);
			goto oomem;
		}
		if (old_ptr != p->g->setbits) {
			for (i = 0; i < no; i++)
				p->g->sets[i].ptr = p->g->setbits + css*(i/CHAR_BIT);
		}
		(void) memset((char *)p->g->setbits + (nbytes - css), 0, css);
	}

	cs = &p->g->sets[no];
	cs->ptr = p->g->setbits + css*((no)/CHAR_BIT);
	cs->mask = 1 << (unsigned int)((no) % CHAR_BIT);
	cs->hash = 0;
	cs->smultis = 0;
	cs->multis = NULL;

	return(cs);

oomem:
	SETERROR(REG_ESPACE);
	return NULL;
}

static void
freeset(
    struct parse *p,
    cset *cs)
{
	size_t i;
	cset *top;
	size_t css;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	top = &p->g->sets[p->g->ncsets];
	css = (size_t)p->g->csetsize;

	for (i = 0; i < css; i++)
		CHsub(cs, (int)i);
	if (cs == top-1)
		p->g->ncsets--;
}

static sopno
freezeset(
    struct parse *p,
    cset *cs)
{
	uch h;
	size_t i;
	cset *top;
	cset *cs2;
	size_t css;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	h = cs->hash;
	top = &p->g->sets[p->g->ncsets];
	css = (size_t)p->g->csetsize;

	for (cs2 = &p->g->sets[0]; cs2 < top; cs2++)
		if (cs2->hash == h && cs2 != cs) {
			for (i = 0; i < css; i++)
				if (!!CHIN(cs2, i) != !!CHIN(cs, i))
					break;
			if (i == css)
				break;
		}

	if (cs2 < top) {
		freeset(p, cs);
		cs = cs2;
	}

	return (sopno)(cs - p->g->sets);
}

static int
firstch(
    struct parse *p,
    cset *cs)
{
	size_t i;
	size_t css;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	css = (size_t)p->g->csetsize;

	for (i = 0; i < css; i++)
		if (CHIN(cs, i))
			return((char)i);
	assert(never);
	return(0);
}

static int
nch(
    struct parse *p,
    cset *cs)
{
	size_t i;
	size_t css;
	int n = 0;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	css = (size_t)p->g->csetsize;

	for (i = 0; i < css; i++)
		if (CHIN(cs, i))
			n++;
	return(n);
}

static void
mcadd(
    struct parse *p,
    cset *cs,
    const char *cp)
{
	size_t oldend;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);
	_DIAGASSERT(cp != NULL);

	oldend = cs->smultis;

	cs->smultis += strlen(cp) + 1;
	if (cs->multis == NULL)
		cs->multis = malloc(cs->smultis);
	else
		cs->multis = realloc(cs->multis, cs->smultis);
	if (cs->multis == NULL) {
		SETERROR(REG_ESPACE);
		return;
	}

	(void) strcpy(cs->multis + oldend - 1, cp);
	cs->multis[cs->smultis - 1] = '\0';
}

#if 0
static void
mcsub(
    cset *cs,
    char *cp)
{
	char *fp;
	size_t len;

	_DIAGASSERT(cs != NULL);
	_DIAGASSERT(cp != NULL);

	fp = mcfind(cs, cp);
	len = strlen(fp);

	assert(fp != NULL);
	(void) memmove(fp, fp + len + 1,
				cs->smultis - (fp + len + 1 - cs->multis));
	cs->smultis -= len;

	if (cs->smultis == 0) {
		free(cs->multis);
		cs->multis = NULL;
		return;
	}

	cs->multis = realloc(cs->multis, cs->smultis);
	assert(cs->multis != NULL);
}

static int
mcin(
    cset *cs,
    char *cp)
{

	_DIAGASSERT(cs != NULL);
	_DIAGASSERT(cp != NULL);

	return(mcfind(cs, cp) != NULL);
}

static char *
mcfind(
    cset *cs,
    char *cp)
{
	char *p;

	_DIAGASSERT(cs != NULL);
	_DIAGASSERT(cp != NULL);

	if (cs->multis == NULL)
		return(NULL);
	for (p = cs->multis; *p != '\0'; p += strlen(p) + 1)
		if (strcmp(cp, p) == 0)
			return(p);
	return(NULL);
}
#endif

static void
mcinvert(
    struct parse *p,
    cset *cs)
{

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	assert(cs->multis == NULL);
}

static void
mccase(
    struct parse *p,
    cset *cs)
{

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(cs != NULL);

	assert(cs->multis == NULL);
}

static int
isinsets(
    struct re_guts *g,
    int c)
{
	uch *col;
	size_t i;
	size_t ncols;
	unsigned uc = (unsigned char)c;

	_DIAGASSERT(g != NULL);

	if (g->setbits == NULL)
		return 0;

	ncols = (g->ncsets+(CHAR_BIT-1)) / CHAR_BIT;

	for (i = 0, col = g->setbits; i < ncols; i++, col += g->csetsize)
		if (col[uc] != 0)
			return(1);
	return(0);
}

static int
samesets(
    struct re_guts *g,
    int c1,
    int c2)
{
	uch *col;
	size_t i;
	size_t ncols;
	unsigned uc1 = (unsigned char)c1;
	unsigned uc2 = (unsigned char)c2;

	_DIAGASSERT(g != NULL);

	ncols = (g->ncsets+(CHAR_BIT-1)) / CHAR_BIT;

	for (i = 0, col = g->setbits; i < ncols; i++, col += g->csetsize)
		if (col[uc1] != col[uc2])
			return(0);
	return(1);
}

static void
categorize(
    struct parse *p,
    struct re_guts *g)
{
	cat_t *cats;
	int c;
	int c2;
	cat_t cat;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(g != NULL);

	cats = g->categories;

	if (p->error != 0)
		return;

	for (c = CHAR_MIN; c <= CHAR_MAX; c++)
		if (cats[c] == 0 && isinsets(g, c)) {
			_DIAGASSERT(__type_fit(unsigned char,
			    g->ncategories + 1));
			cat = g->ncategories++;
			cats[c] = cat;
			for (c2 = c+1; c2 <= CHAR_MAX; c2++)
				if (cats[c2] == 0 && samesets(g, c, c2))
					cats[c2] = cat;
		}
}

static sopno
dupl(
    struct parse *p,
    sopno start,
    sopno finish)
{
	sopno ret;
	sopno len = finish - start;

	_DIAGASSERT(p != NULL);

	ret = HERE();

	assert(finish >= start);
	if (len == 0)
		return(ret);
	if (!enlarge(p, p->ssize + len))
		return ret;
	(void)memcpy(p->strip + p->slen, p->strip + start,
	    (size_t)len * sizeof(sop));
	p->slen += len;
	return(ret);
}

static void
doemit(
    struct parse *p,
    sop op,
    sopno opnd)
{
	_DIAGASSERT(p != NULL);

	if (p->error != 0)
		return;

	assert(opnd < 1<<OPSHIFT);

	if (p->slen >= p->ssize)
		if (!enlarge(p, (p->ssize+1) / 2 * 3))
			return;

	p->strip[p->slen++] = (sop)SOP(op, opnd);
}

static void
doinsert(
    struct parse *p,
    sop op,
    sopno opnd,
    sopno pos)
{
	sopno sn;
	sop s;
	int i;

	_DIAGASSERT(p != NULL);

	if (p->error != 0)
		return;

	sn = HERE();
	EMIT(op, opnd);
	assert(HERE() == sn+1);
	s = p->strip[sn];

	assert(pos > 0);
	for (i = 1; i < NPAREN; i++) {
		if (p->pbegin[i] >= pos) {
			p->pbegin[i]++;
		}
		if (p->pend[i] >= pos) {
			p->pend[i]++;
		}
	}

	memmove(&p->strip[pos+1], &p->strip[pos], (HERE()-pos-1)*sizeof(sop));
	p->strip[pos] = s;
}

static void
dofwd(
    struct parse *p,
    sopno pos,
    sopno value)
{

	_DIAGASSERT(p != NULL);

	if (p->error != 0)
		return;

	assert(value < 1<<OPSHIFT);
	p->strip[pos] = (sop)(OP(p->strip[pos]) | value);
}

static int
enlarge(struct parse *p, sopno size)
{
	_DIAGASSERT(p != NULL);

	if (p->ssize >= size)
		return 1;

	if (MEMSIZE(p) > MEMLIMIT || reallocarr(&p->strip, size, sizeof(sop))) {
		SETERROR(REG_ESPACE);
		return 0;
	}
	p->ssize = size;
	return 1;
}

static void
stripsnug(
    struct parse *p,
    struct re_guts *g)
{

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(g != NULL);

	g->nstates = p->slen;
	g->strip = p->strip;
	reallocarr(&g->strip, p->slen, sizeof(sop));
}

static void
findmust(
    struct parse *p,
    struct re_guts *g)
{
	sop *scan;
	sop *start = NULL;
	sop *newstart = NULL;
	sopno newlen;
	sop s;
	char *cp;
	sopno i;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(g != NULL);

	if (p->error != 0)
		return;

	newlen = 0;
	scan = g->strip + 1;
	do {
		s = *scan++;
		switch (OP(s)) {
		case OCHAR:
			if (newlen == 0)
				newstart = scan - 1;
			newlen++;
			break;
		case OPLUS_:
		case OLPAREN:
		case ORPAREN:
			break;
		case OQUEST_:
		case OCH_:
			scan--;
			do {
				scan += OPND(s);
				s = *scan;
				if (OP(s) != O_QUEST && OP(s) != O_CH &&
							OP(s) != OOR2) {
					g->iflags |= BAD;
					return;
				}
			} while (OP(s) != O_QUEST && OP(s) != O_CH);
		default:
			if (newlen > g->mlen) {
				start = newstart;
				g->mlen = newlen;
			}
			newlen = 0;
			break;
		}
	} while (OP(s) != OEND);

	if (start == NULL)
		g->mlen = 0;

	if (g->mlen == 0)
		return;

	g->must = malloc((size_t)g->mlen + 1);
	if (g->must == NULL) {
		g->mlen = 0;
		return;
	}
	cp = g->must;
	scan = start;
	for (i = g->mlen; i > 0; i--) {
		while (OP(s = *scan++) != OCHAR)
			continue;
		assert(cp < g->must + g->mlen);
		*cp++ = (char)OPND(s);
	}
	assert(cp == g->must + g->mlen);
	*cp++ = '\0';
}

static sopno
pluscount(
    struct parse *p,
    struct re_guts *g)
{
	sop *scan;
	sop s;
	sopno plusnest = 0;
	sopno maxnest = 0;

	_DIAGASSERT(p != NULL);
	_DIAGASSERT(g != NULL);

	if (p->error != 0)
		return(0);

	scan = g->strip + 1;
	do {
		s = *scan++;
		switch (OP(s)) {
		case OPLUS_:
			plusnest++;
			break;
		case O_PLUS:
			if (plusnest > maxnest)
				maxnest = plusnest;
			plusnest--;
			break;
		}
	} while (OP(s) != OEND);
	if (plusnest != 0)
		g->iflags |= BAD;
	return(maxnest);
}
