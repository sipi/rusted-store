#!/usr/bin/env python3
"""Jeu de données de type LUBM, pour mesurer l'inférence.

Le *Lehigh University Benchmark* décrit des universités synthétiques : départements,
enseignants, étudiants, cours, publications. Son générateur officiel est en Java et son
ontologie emploie des constructions OWL ; ce module en reproduit la forme avec la seule
bibliothèque standard de Python, et un schéma ramené à RDFS : hiérarchies de classes et
de propriétés, domaines, co-domaines.

Les données n'énoncent que les classes et les propriétés les plus précises (un
professeur titulaire est un `ub:FullProfessor` qui `ub:worksFor` son département) ; les
requêtes demandent les plus générales (`ub:Professor`, `ub:Person`, `ub:memberOf`). Sans
inférence, elles ne trouvent rien ou presque.

Les chiffres obtenus ne sont pas comparables aux résultats publiés de LUBM : le
générateur et le schéma diffèrent.

    python3 bench/lubm.py --universities 1 --output lubm.nt
"""

import argparse
import random
import sys

UB = "http://swat.cse.lehigh.edu/onto/univ-bench.owl#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
RDFS = "http://www.w3.org/2000/01/rdf-schema#"

# Hiérarchie des classes : (classe, sur-classe).
CLASSES = [
    ("Employee", "Person"),
    ("Faculty", "Employee"),
    ("Professor", "Faculty"),
    ("FullProfessor", "Professor"),
    ("AssociateProfessor", "Professor"),
    ("AssistantProfessor", "Professor"),
    ("Lecturer", "Faculty"),
    ("Student", "Person"),
    ("UndergraduateStudent", "Student"),
    ("GraduateStudent", "Student"),
    ("TeachingAssistant", "Person"),
    ("ResearchAssistant", "Person"),
    ("University", "Organization"),
    ("Department", "Organization"),
    ("ResearchGroup", "Organization"),
    ("Course", "Work"),
    ("GraduateCourse", "Course"),
    ("Research", "Work"),
]

# Propriétés : (propriété, sur-propriété, domaine, co-domaine) ; None : non déclaré.
PROPERTIES = [
    ("memberOf", None, "Person", "Organization"),
    ("worksFor", "memberOf", "Employee", "Organization"),
    ("headOf", "worksFor", "Professor", "Department"),
    ("subOrganizationOf", None, "Organization", "Organization"),
    ("degreeFrom", None, "Person", "University"),
    ("undergraduateDegreeFrom", "degreeFrom", None, None),
    ("mastersDegreeFrom", "degreeFrom", None, None),
    ("doctoralDegreeFrom", "degreeFrom", None, None),
    ("takesCourse", None, "Student", "Course"),
    ("teacherOf", None, "Faculty", "Course"),
    ("teachingAssistantOf", None, "TeachingAssistant", "Course"),
    ("advisor", None, "Person", "Professor"),
    ("publicationAuthor", None, "Publication", "Person"),
    ("researchProject", None, "ResearchGroup", "Research"),
    ("name", None, None, None),
    ("emailAddress", None, "Person", None),
    ("telephone", None, "Person", None),
    ("researchInterest", None, None, None),
]

# Effectifs d'un département : ceux du générateur de LUBM.
FACULTY = [("FullProfessor", 7, 10), ("AssociateProfessor", 10, 14), ("AssistantProfessor", 8, 11), ("Lecturer", 5, 7)]
PUBLICATIONS = {"FullProfessor": (15, 20), "AssociateProfessor": (10, 18), "AssistantProfessor": (5, 10), "Lecturer": (0, 5)}
RESEARCH_AREAS = 30


class Writer:
    """Écrit des triplets en N-Triples."""

    def __init__(self, out):
        self.out = out
        self.count = 0

    def triple(self, subject, predicate, value):
        self.out.write(f"<{subject}> <{predicate}> {value} .\n")
        self.count += 1

    def link(self, subject, prop, target):
        self.triple(subject, UB + prop, f"<{target}>")

    def text(self, subject, prop, value):
        self.triple(subject, UB + prop, f'"{value}"')

    def a(self, subject, cls):
        self.triple(subject, RDF + "type", f"<{UB}{cls}>")


def schema(writer):
    """Le schéma RDFS : sous-classes, sous-propriétés, domaines, co-domaines."""
    for cls, parent in CLASSES:
        writer.triple(UB + cls, RDFS + "subClassOf", f"<{UB}{parent}>")
    for prop, parent, domain, target in PROPERTIES:
        if parent:
            writer.triple(UB + prop, RDFS + "subPropertyOf", f"<{UB}{parent}>")
        if domain:
            writer.triple(UB + prop, RDFS + "domain", f"<{UB}{domain}>")
        if target:
            writer.triple(UB + prop, RDFS + "range", f"<{UB}{target}>")


def university_iri(index):
    return f"http://www.University{index}.edu"


def person(writer, iri, name, department):
    writer.text(iri, "name", name)
    writer.text(iri, "emailAddress", f"{name}@{department.split('//')[1]}")
    writer.text(iri, "telephone", "xxx-xxx-xxxx")


def department(writer, rng, university, index, universities):
    base = f"http://www.Department{index}.University{university}.edu"
    writer.a(base, "Department")
    writer.text(base, "name", f"Department{index}")
    writer.link(base, "subOrganizationOf", university_iri(university))
    some_university = lambda: university_iri(rng.randrange(max(universities, 50)))

    # Enseignants, leurs cours et leurs publications.
    faculty, professors, courses, graduate_courses = [], [], [], []
    for cls, low, high in FACULTY:
        for number in range(rng.randint(low, high)):
            iri = f"{base}/{cls}{number}"
            faculty.append(iri)
            if cls != "Lecturer":
                professors.append(iri)
            writer.a(iri, cls)
            person(writer, iri, f"{cls}{number}", base)
            writer.link(iri, "worksFor", base)
            writer.link(iri, "undergraduateDegreeFrom", some_university())
            writer.link(iri, "mastersDegreeFrom", some_university())
            writer.link(iri, "doctoralDegreeFrom", some_university())
            writer.text(iri, "researchInterest", f"Research{rng.randrange(RESEARCH_AREAS)}")
            for _ in range(rng.randint(1, 2)):
                course = f"{base}/Course{len(courses)}"
                courses.append(course)
                writer.a(course, "Course")
                writer.text(course, "name", f"Course{len(courses) - 1}")
                writer.link(iri, "teacherOf", course)
            for _ in range(rng.randint(1, 2)):
                course = f"{base}/GraduateCourse{len(graduate_courses)}"
                graduate_courses.append(course)
                writer.a(course, "GraduateCourse")
                writer.text(course, "name", f"GraduateCourse{len(graduate_courses) - 1}")
                writer.link(iri, "teacherOf", course)
            low_pub, high_pub = PUBLICATIONS[cls]
            for publication in range(rng.randint(low_pub, high_pub)):
                paper = f"{iri}/Publication{publication}"
                writer.a(paper, "Publication")
                writer.text(paper, "name", f"Publication{publication}")
                writer.link(paper, "publicationAuthor", iri)
    writer.link(f"{base}/FullProfessor0", "headOf", base)

    # Étudiants de premier cycle.
    for number in range(len(faculty) * rng.randint(8, 14)):
        iri = f"{base}/UndergraduateStudent{number}"
        writer.a(iri, "UndergraduateStudent")
        person(writer, iri, f"UndergraduateStudent{number}", base)
        writer.link(iri, "memberOf", base)
        for course in rng.sample(courses, rng.randint(2, 4)):
            writer.link(iri, "takesCourse", course)
        if rng.randrange(5) == 0:
            writer.link(iri, "advisor", rng.choice(professors))

    # Étudiants de cycles supérieurs.
    for number in range(len(faculty) * rng.randint(3, 4)):
        iri = f"{base}/GraduateStudent{number}"
        writer.a(iri, "GraduateStudent")
        person(writer, iri, f"GraduateStudent{number}", base)
        writer.link(iri, "memberOf", base)
        writer.link(iri, "undergraduateDegreeFrom", some_university())
        advisor = rng.choice(professors)
        writer.link(iri, "advisor", advisor)
        for course in rng.sample(graduate_courses, rng.randint(1, 3)):
            writer.link(iri, "takesCourse", course)
        if rng.randrange(5) == 0:
            writer.a(iri, "TeachingAssistant")
            writer.link(iri, "teachingAssistantOf", rng.choice(courses))
        elif rng.randrange(4) == 0:
            writer.a(iri, "ResearchAssistant")
        for publication in range(rng.randint(0, 2)):
            writer.link(f"{advisor}/Publication{publication}", "publicationAuthor", iri)

    # Groupes de recherche.
    for number in range(rng.randint(10, 20)):
        group = f"{base}/ResearchGroup{number}"
        writer.a(group, "ResearchGroup")
        writer.link(group, "subOrganizationOf", base)


def generate(out, universities, seed=0):
    """Écrit le schéma puis `universities` universités ; renvoie le nombre de triplets."""
    writer = Writer(out)
    schema(writer)
    for university in range(universities):
        # Une graine par université : les premières universités sont les mêmes quelle
        # que soit la taille demandée.
        rng = random.Random(seed * 1_000_003 + university)
        iri = university_iri(university)
        writer.a(iri, "University")
        writer.text(iri, "name", f"University{university}")
        for index in range(rng.randint(15, 25)):
            department(writer, rng, university, index, universities)
    return writer.count


PREFIX = f"PREFIX ub: <{UB}> PREFIX rdf: <{RDF}> PREFIX rdfs: <{RDFS}> "
DEPARTMENT0 = "<http://www.Department0.University0.edu>"

# Requêtes : celles de LUBM dont le sens se garde sous RDFS (les requêtes 11 et 12
# demandent la transitivité et une classe définie, qui relèvent d'OWL).
QUERIES = [
    ("L1", "étudiants de cycle supérieur d'un cours", f"SELECT ?x WHERE {{ ?x rdf:type ub:GraduateStudent . ?x ub:takesCourse <http://www.Department0.University0.edu/GraduateCourse0> }}"),
    ("L2", "triangle étudiant, université, département", "SELECT ?x ?y ?z WHERE { ?x rdf:type ub:GraduateStudent . ?y rdf:type ub:University . ?z rdf:type ub:Department . ?x ub:memberOf ?z . ?z ub:subOrganizationOf ?y . ?x ub:undergraduateDegreeFrom ?y }"),
    ("L3", "publications d'un auteur", "SELECT ?x WHERE { ?x rdf:type ub:Publication . ?x ub:publicationAuthor <http://www.Department0.University0.edu/AssistantProfessor0> }"),
    ("L4", "professeurs d'un département", f"SELECT ?x ?n ?e ?t WHERE {{ ?x rdf:type ub:Professor . ?x ub:worksFor {DEPARTMENT0} . ?x ub:name ?n . ?x ub:emailAddress ?e . ?x ub:telephone ?t }}"),
    ("L5", "personnes membres d'un département", f"SELECT ?x WHERE {{ ?x rdf:type ub:Person . ?x ub:memberOf {DEPARTMENT0} }}"),
    ("L6", "tous les étudiants", "SELECT ?x WHERE { ?x rdf:type ub:Student }"),
    ("L7", "étudiants des cours d'un enseignant", "SELECT ?x ?y WHERE { ?x rdf:type ub:Student . ?y rdf:type ub:Course . ?x ub:takesCourse ?y . <http://www.Department0.University0.edu/AssociateProfessor0> ub:teacherOf ?y }"),
    ("L8", "étudiants d'une université et leur adresse", "SELECT ?x ?y ?z WHERE { ?x rdf:type ub:Student . ?y rdf:type ub:Department . ?x ub:memberOf ?y . ?y ub:subOrganizationOf <http://www.University0.edu> . ?x ub:emailAddress ?z }"),
    ("L9", "triangle étudiant, directeur, cours", "SELECT ?x ?y ?z WHERE { ?x rdf:type ub:Student . ?y rdf:type ub:Faculty . ?z rdf:type ub:Course . ?x ub:advisor ?y . ?y ub:teacherOf ?z . ?x ub:takesCourse ?z }"),
    ("L10", "étudiants d'un cours", "SELECT ?x WHERE { ?x rdf:type ub:Student . ?x ub:takesCourse <http://www.Department0.University0.edu/GraduateCourse0> }"),
    ("L13", "diplômés d'une université", "SELECT ?x WHERE { ?x rdf:type ub:Person . ?x ub:degreeFrom <http://www.University0.edu> }"),
    ("L14", "tous les étudiants de premier cycle", "SELECT ?x WHERE { ?x rdf:type ub:UndergraduateStudent }"),
]


def main(argv=None):
    parser = argparse.ArgumentParser(description="Jeu de données de type LUBM, en N-Triples.")
    parser.add_argument("--universities", type=int, default=1, help="nombre d'universités (environ 100 000 triplets chacune)")
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--output", help="fichier de sortie (par défaut : la sortie standard)")
    options = parser.parse_args(argv)
    if options.universities < 1:
        parser.error("--universities doit valoir au moins 1")
    if options.output:
        with open(options.output, "w", encoding="utf-8") as out:
            count = generate(out, options.universities, options.seed)
    else:
        count = generate(sys.stdout, options.universities, options.seed)
    print(f"{count} triplets", file=sys.stderr)


if __name__ == "__main__":
    main()
